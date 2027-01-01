//! Application controller: owns radio, DSP, decoder, QSO sequencer and call queue,
//! drives them from `tick()`, handles keyboard input and produces `UiSnapshot`s.

use std::io::Write as _;
use std::time::{Duration, Instant};

use chrono::Utc;
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ft8_queue_engine::Mode;

use crate::answering::AmOrder;
use crate::manual::ManualView;
use crate::adif::{append_adif_record, load_adif_worked, AdifRecord};
use crate::awards::{Award, Worked};
use crate::band::{band_dial_freq, canon_band, freq_to_band, mode_name, parse_digital_mode};
use crate::config::{Config, DigitalModeArg, Units, parse_swr_step};
use crate::dsp::{
    encode_tx_audio, recommend_clear_tx_freq, DecodeBatch, DecoderWorker, RxDsp, SignalActivity,
    SlotClock,
};
use crate::pskreporter::{unix_now, PskReporter, Spot};
use crate::qrz::{mask_api_key, pending_path, QrzOutcome, QrzTiming, QrzWorker};
use crate::qso::{parse_ft8_message, DirectedPayload, ParsedMessage, QsoSequencer, QsoStage, TxSlot};
use crate::queue::{CallQueue, QueueAction, QueueEntry, QueueKey, QueueSort, RecentCq};
use crate::radio::{spawn_radio, RadioCommand, RadioEvent, RadioHandle, RadioState};
use crate::settings::{resolve_config_path, UserSettings};
use crate::ui::{fmt_expire, fmt_max_calls, fmt_retention};
use crate::view::{PastActivation, ActivateForm, Collapsed, SECTIONS, LogPrompt, LogbookView, HeardView, LoggedBanner, QrzStatus, LOGGED_BANNER_MS, DecodeKind, DecodeRow, ModalState, Pane, UiSnapshot};

pub const MAX_DECODES: usize = 300;
pub const MAX_LOG: usize = 200;
const FREQ_STEP_HZ: f32 = 50.0;
const TX_START_WINDOW_S: f64 = 1.5;
/// How long into a slot to hold a transmission for the previous slot's decode, so that
/// we answer what was just said. Later than this and we send what we have.
const DECODE_WAIT_S: f64 = 1.2;
/// How long to wait for the DX's 73 after sending RR73 (about two of their slots).
/// The CQ directive a Run sends; `none` means a plain CQ.
fn run_directive(setting: &str) -> Option<String> {
    let d = setting.trim();
    (!d.is_empty() && !d.eq_ignore_ascii_case("none")).then(|| d.to_ascii_uppercase())
}

/// `YYYYMMDD` as `YYYY-MM-DD`.
fn utc_day(date: &str) -> String {
    match (date.get(..4), date.get(4..6), date.get(6..8)) {
        (Some(y), Some(m), Some(d)) => format!("{y}-{m}-{d}"),
        _ => date.to_string(),
    }
}

fn fmt_am_max(max: usize) -> String {
    if max == 0 { "unlimited callers".into() } else { format!("{max} callers") }
}

const EVENT_LOG_NAME: &str = "f8nt-events.log";
const EVENT_LOG_MAX_BYTES: u64 = 5 * 1024 * 1024;

/// Append-only, size-rotated event log on disk (survives restarts).
struct EventFile {
    path: std::path::PathBuf,
    file: Option<std::fs::File>,
    written: u64,
}

impl EventFile {
    fn open(path: std::path::PathBuf) -> Self {
        let mut f = Self { path, file: None, written: 0 };
        f.reopen();
        f
    }

    fn reopen(&mut self) {
        self.file = std::fs::OpenOptions::new().create(true).append(true).open(&self.path).ok();
        self.written = self.file.as_ref().and_then(|f| f.metadata().ok()).map_or(0, |m| m.len());
    }

    fn write(&mut self, msg: &str) {
        if self.written >= EVENT_LOG_MAX_BYTES {
            // Keep one previous generation: f8nt-events.log.1
            let mut old = self.path.clone().into_os_string();
            old.push(".1");
            let _ = std::fs::rename(&self.path, old);
            self.reopen();
        }
        let line = format!("{} {msg}\n", Utc::now().format("%Y-%m-%d %H:%M:%SZ"));
        if let Some(f) = self.file.as_mut() {
            if f.write_all(line.as_bytes()).is_ok() {
                self.written += line.len() as u64;
            }
        }
    }
}

/// Longest a timed-out Run keeps going to finish the contact in progress.
const WIND_DOWN_MAX: Duration = Duration::from_secs(600);

const FINAL_WAIT: std::time::Duration = std::time::Duration::from_secs(35);
/// Ignore power/SWR readings this long after key-down (radio ramp-up transient).
/// On an over-limit reading, drop drive by this many percent points and retry...
const SAFETY_BACKOFF_STEP: u8 = 5;
/// ...up to this many times (3 x 5% = 15%) before the full lockout and pop-up.
const SAFETY_BACKOFF_TRIES: u8 = 3;
/// Band changes this soon after the radio connects don't clear the saved queue.
const BAND_SETTLE: std::time::Duration = std::time::Duration::from_secs(10);
/// Courtesy 73s sent to one station before we stop answering its repeats.
const MAX_COURTESY_73: u8 = 3;
/// After this many give-ups on one station within `GAVE_UP_HOLD`, stop auto-answering it.
const MAX_GIVE_UPS: u8 = 2;
const GAVE_UP_HOLD: std::time::Duration = std::time::Duration::from_secs(600);
/// Longest we hold a commanded frequency against the radio's reports.
const QSY_SETTLE: std::time::Duration = std::time::Duration::from_secs(3);
const TX_SAFETY_GRACE: std::time::Duration = std::time::Duration::from_millis(400);
/// The meter is instantaneous: power must stay over the limit this long to act on it.
const POWER_SUSTAIN: Duration = Duration::from_secs(1);
/// After a drive change the output may surge while the radio settles.
const POWER_SETTLE: Duration = Duration::from_millis(1500);
/// This far over the limit (50 W against 35 W) is acted on at once.
const POWER_HARD_FACTOR: f32 = 10.0 / 7.0;

pub struct App {
    pub cfg: Config,
    pub mode: Mode,
    pub radio: RadioHandle,
    pub radio_state: RadioState,
    pub dsp: RxDsp,
    pub decoder: DecoderWorker,
    pub qrz: QrzWorker,
    pub psk: PskReporter,
    pub heard: crate::heardme::HeardStore,
    heard_client: Option<crate::heardme::HeardMeClient>,
    heard_live: bool,
    heard_status: String,
    pub qso: QsoSequencer,
    pub queue: CallQueue,
    pub tx_gain: f32,

    pub decodes: Vec<DecodeRow>,
    pub event_log: Vec<String>,

    pub focused: Pane,
    pub decode_sel: usize,
    pub queue_sel: usize,
    pub cq_sel: usize,
    pub tx_sel: usize,
    pub modal: ModalState,
    pub status_msg: Option<String>,

    pub should_quit: bool,
    pub tx_in_progress: bool,
    /// Set after we send RR73: hold the QSO open briefly for the DX's closing 73 (the log trigger).
    awaiting_final: Option<Instant>,
    /// Set when a safety limit (watts / SWR) tripped; blocks all TX until cleared.
    tx_lockout: Option<String>,
    safety_alert_at: Option<Instant>,
    safety_alert_dismissed: bool,
    /// The last key press before Run timed out; set while its pop-up is up.
    idle_since: Option<Instant>,
    /// The Run timed out mid-contact: when, and the TX turn limit to restore afterwards.
    winding_down: Option<(Instant, u32)>,
    /// Drive back-offs applied since the last clean transmission (max `SAFETY_BACKOFF_TRIES`).
    safety_backoffs: u8,
    /// Queue pane shows only the current band/mode, without the band/mode tags.
    /// Message slot and DX of the transmission on the air.
    /// Start time of the slot still being decoded.
    decode_pending: Option<u32>,
    /// Our transmissions that began while it was: they belong after its decodes.
    tx_rows_ahead: usize,
    /// Slot, target and report of the transmission on the air.
    tx_sent: Option<(crate::qso::TxSlot, String, i32)>,
    /// Commands entered this session, oldest first, and how far Up has gone back.
    history: Vec<String>,
    history_back: usize,
    /// What was typed before Up was first pressed.
    history_draft: String,
    /// When each (call, band, mode) was last logged, for [`REPEAT_WINDOW`].
    just_logged: std::collections::HashMap<(String, String, &'static str), Instant>,
    single_band: bool,
    /// Dial frequency we just commanded, until the radio reports it.
    qsy: Option<(u64, Instant)>,
    /// Set when the config file could not be read: don't auto-save over it.
    pub keep_config_on_exit: bool,
    /// `--adif` was given, so it wins over the saved log path at the next start.
    pub adif_from_cli: bool,
    /// Logbook screen data, held while it is open.
    logbook: Option<std::sync::Arc<LogbookView>>,
    /// Stations we gave up on, how often and when, so a repeating caller can't hold the radio.
    gave_up: std::collections::HashMap<String, (u8, Instant)>,
    /// The operator stopped transmitting (H, Esc, TX off): nothing keys until they resume.
    operator_halt: bool,
    /// Something has been sent this session (courtesy 73s need that).
    tx_used: bool,
    /// Courtesy 73s queued per call, so a station repeating itself can't key us forever.
    courtesy_counts: std::collections::HashMap<String, u8>,
    /// Our last transmission's reply slot has not been decoded yet (set to when it ended).
    reply_due: Option<Instant>,
    /// Last known band (never "ANY" once set), to notice band changes.
    last_band: &'static str,
    /// When the radio (re)connected; band changes right after that are just it syncing up.
    connected_since: Option<Instant>,
    /// The answering-machine caller being worked, so it can go back on the list if it fails.
    am_active: Option<crate::answering::AmEntry>,
    /// When the current transmission began (for the key-down grace period).
    tx_active_since: Option<Instant>,
    /// Power over the limit: since when, and the highest reading.
    over_power: Option<(Instant, f32)>,
    /// When F8nt last changed the drive.
    power_set_at: Option<Instant>,
    /// Last logged QSO + when, for the banner/flash.
    logged: Option<(Instant, LoggedBanner)>,
    /// Program launch time (for the session run-time readout).
    started: Instant,
    /// (our callsign, band) of each QSO logged since launch.
    session: Vec<(String, String)>,
    /// QSOs in the ADIF log (loaded at start + logged this session).
    log_total: u32,
    /// True after the first `X` press; a second consecutive `X` clears the queue.
    clear_armed: bool,
    show_helpers: bool,
    pub am: crate::answering::AnsweringMachine,
    am_sel: usize,
    am_clear_armed: bool,
    view_mode: crate::view::ViewMode,
    event_file: Option<EventFile>,
    /// Clear-TX-frequency recommendation, re-analyzed once per slot (not every frame).
    rec_tx_freq: Option<f32>,
    pub last_tx_slot_index: Option<u64>,
    /// Courtesy 73s owed to already-logged stations that keep repeating RRR/RR73
    /// while we are busy with someone else: (call, tx_even).
    pending_73: Vec<(String, bool)>,
    /// True while the transmission in flight is a courtesy 73 (not the sequencer's message).
    tx_is_courtesy_73: bool,
    pub state_dirty: bool,
    /// True when the operator started CQ mode (`C` / `:cq`), so dropping or
    /// timing out on an answering QSO returns straight back to calling CQ.
    pub return_to_cq: bool,
    /// Run (activator) mode. Never saved: F8nt must not start transmitting at launch.
    run: Option<RunState>,
    /// When our own call was last sent while on the air under an event call.
    last_id: Option<Instant>,
    /// The transmission in flight is that identification.
    tx_is_id: bool,
    /// The Run directive to go back to when an activation ends.
    prior_directive: Option<String>,
    collapsed: Collapsed,
    /// Highest power measured in the transmission under way, and in the last one.
    tx_peak_watts: f32,
    last_tx_watts: f32,
    /// Last key press, for the Run operator watchdog.
    last_key: Instant,
    /// UTC date (`YYYY-MM-DD`) of each contact in the active log.
    log_days: Vec<String>,
    /// When each contact of this session was logged, for the rate.
    contact_times: Vec<Instant>,
}

/// A command that sets the QRZ key: never shown, logged or kept for recall.
fn carries_key(input: &str) -> bool {
    let mut words = input.trim_start_matches([':', ' ']).split_whitespace();
    let command = words.next().unwrap_or_default().to_ascii_lowercase();
    matches!(command.as_str(), "qrz-key" | "qrz-api-key" | "qrz")
        && words.next().is_some_and(|a| !a.eq_ignore_ascii_case("clear"))
}

/// Band Activity held on an older line goes back to the newest after this long untouched.
const BAND_HOLD: Duration = Duration::from_secs(60);

/// A station calling again this soon after we logged them didn't get our confirmation.
const REPEAT_WINDOW: Duration = Duration::from_secs(600);

/// What a Run holds fixed, and what to put back when it ends.
struct RunState {
    tx_even: bool,
    previous_hold: bool,
    started: Instant,
    /// Contacts logged since our last CQ, and when that was.
    since_cq_qsos: u32,
    last_cq: Instant,
    /// An interval CQ has gone out and the slot for its answers is still to come.
    cq_listen: bool,
}

/// Tests must never reach the real qrz.com: theirs is a local port nothing listens on.
const QRZ_URL: &str = if cfg!(test) {
    "http://127.0.0.1:9/api"
} else {
    crate::qrz::DEFAULT_QRZ_API_URL
};

fn hhmmss(secs: u32) -> String {
    format!("{:02}{:02}{:02}", (secs / 3600) % 24, (secs / 60) % 60, secs % 60)
}

impl App {
    pub fn new(cfg: Config) -> Self {
        let mode: Mode = cfg.mode.into();
        let my_call = cfg.normalized_call();
        let mut queue = CallQueue::new(
            cfg.tx_turns,
            cfg.silence_timeout,
            cfg.cq_ttl,
            cfg.call_b4,
            cfg.arm,
        );
        queue.my_grid = cfg.normalized_grid();
        queue.hide_logged = cfg.hide_logged;
        queue.lever_unqueued = cfg.lever_unqueued;
        if let Some(awards) = Award::parse_list(&cfg.awards) {
            queue.awards = awards;
        }
        queue.max_calls = cfg.queue_max_calls;
        queue.expire_s = cfg.queue_expire;
        let (sort, then) = QueueSort::parse_order(&cfg.queue_sort).unwrap_or_default();
        queue.set_sort(sort, then);
        queue.hunt = cfg.queue_mode.eq_ignore_ascii_case("hunt");
        queue.set_watch_bands(cfg.bands.as_deref());
        queue.set_watch_modes(cfg.modes.as_deref());

        let radio_state = RadioState {
            dial_freq_hz: cfg.initial_freq_hz(),
            ..RadioState::default()
        };
        let mut qso = QsoSequencer::new(
            my_call.clone(),
            cfg.normalized_grid(),
            cfg.rx_freq,
            cfg.tx_freq,
        );
        qso.max_step_attempts = cfg.tx_turns;
        let tx_gain = cfg.tx_gain.clamp(0.05, 1.0);
        let radio = spawn_radio(&cfg);
        let decoder = DecoderWorker::spawn(my_call.clone(), cfg.depth, mode);
        let qrz = QrzWorker::spawn(QRZ_URL.into(), pending_path(&cfg.adif), QrzTiming::default());
        let psk = PskReporter::spawn();
        psk.set_station(cfg.normalized_call(), cfg.normalized_grid());

        let mut app = Self {
            dsp: RxDsp::new(mode),
            mode,
            radio,
            radio_state,
            decoder,
            qrz,
            psk,
            heard: crate::heardme::HeardStore::new(),
            heard_client: None,
            heard_live: false,
            heard_status: String::new(),
            qso,
            queue,
            tx_gain,
            decodes: Vec::new(),
            event_log: Vec::new(),
            focused: Pane::BandActivity,
            decode_sel: 0,
            queue_sel: 0,
            cq_sel: 0,
            tx_sel: 0,
            modal: ModalState::None,
            status_msg: None,
            should_quit: false,
            tx_in_progress: false,
            awaiting_final: None,
            tx_lockout: None,
            safety_alert_at: None,
            safety_alert_dismissed: false,
            idle_since: None,
            winding_down: None,
            safety_backoffs: 0,
            decode_pending: None,
            tx_rows_ahead: 0,
            tx_sent: None,
            just_logged: Default::default(),
            history: Vec::new(),
            history_back: 0,
            history_draft: String::new(),
            operator_halt: false,
            tx_used: false,
            courtesy_counts: Default::default(),
            reply_due: None,
            gave_up: Default::default(),
            keep_config_on_exit: false,
            adif_from_cli: false,
            logbook: None,
            qsy: None,
            single_band: cfg.single_band,
            last_band: "ANY",
            connected_since: None,
            am_active: None,
            tx_active_since: None,
            over_power: None,
            power_set_at: None,
            logged: None,
            started: Instant::now(),
            session: Vec::new(),
            log_total: 0,
            clear_armed: false,
            show_helpers: !cfg.hide_helpers,
            am: {
                let mut am = crate::answering::AnsweringMachine::new();
                am.disabled = cfg.no_answering_machine;
                am.max = cfg.am_max;
                am.order = AmOrder::parse(&cfg.am_order).unwrap_or_default();
                am.my_grid = cfg.grid.to_ascii_uppercase();
                am
            },
            am_sel: 0,
            am_clear_armed: false,
            view_mode: crate::view::ViewMode::parse(&cfg.view).unwrap_or_default(),
            event_file: if cfg.no_event_log {
                None
            } else {
                Some(EventFile::open(cfg.adif.with_file_name(EVENT_LOG_NAME)))
            },
            rec_tx_freq: None,
            last_tx_slot_index: None,
            pending_73: Vec::new(),
            tx_is_courtesy_73: false,
            state_dirty: false,
            return_to_cq: false,
            run: None,
            last_id: None,
            tx_is_id: false,
            prior_directive: None,
            collapsed: Collapsed::parse(&cfg.collapsed),
            tx_peak_watts: 0.0,
            last_tx_watts: 0.0,
            last_key: Instant::now(),
            log_days: Vec::new(),
            contact_times: Vec::new(),
            cfg,
        };

        app.log(format!(
            "F8nt {} — {} {} radio={:?}",
            env!("CARGO_PKG_VERSION"),
            my_call,
            mode_name(mode),
            app.cfg.radio
        ));
        match app.queue.load_state(&app.cfg.state_file) {
            Ok(n) if n > 0 => app.log(format!("loaded {n} queued call(s) from {}", app.cfg.state_file.display())),
            Ok(_) => {}
            Err(e) => {
                app.log(format!("queue state load failed: {e}"));
                match crate::fsutil::keep_bad_copy(&app.cfg.state_file) {
                    Ok(bad) => app.log(format!("kept a copy of the unreadable file at {}", bad.display())),
                    Err(e) => app.log(format!("could not copy it aside: {e}")),
                }
            }
        }
        app.queue.worked_awards = Worked::load(&app.cfg.adif);
        match load_adif_worked(&app.cfg.adif) {
            Ok(list) => {
                let n = list.len();
                app.log_total = n as u32;
                app.log_days = list.iter().map(|r| r.3.clone()).collect();
                for (call, band, _mode, day) in list {
                    if !day.is_empty() {
                        app.queue.worked_days.insert((call, band, day));
                    }
                }
                if n > 0 {
                    app.log(format!("loaded {n} logged QSO(s) from {}", app.cfg.adif.display()));
                }
            }
            Err(e) => app.log(format!("ADIF load failed: {e}")),
        }
        if app.cfg.normalized_call() != app.cfg.home_call() {
            let (on_air, home) = (app.cfg.normalized_call(), app.cfg.home_call());
            app.log(format!("SPECIAL EVENT: on the air as {on_air} ({home} is sent hourly; :activate off to end)"));
        }
        if app.cfg.arm {
            app.log("call queue ARMED".into());
        }
        if let Some(pct) = app.cfg.power {
            app.set_radio_power(pct);
        }
        if app.cfg.psk_reporter {
            app.log("PSK Reporter spotting enabled".into());
        }
        if app.cfg.heard_me {
            app.start_heard();
        }
        if let Some(ref key) = app.cfg.qrz_api_key {
            if !key.trim().is_empty() {
                app.log(format!("QRZ Logbook auto-upload enabled ({})", mask_api_key(key)));
            }
        }
        for note in std::mem::take(&mut app.qrz.load_notes) {
            app.log(note);
        }
        let waiting = app.qrz.pending_count();
        if waiting > 0 {
            let no_key = app.cfg.qrz_api_key.as_deref().is_none_or(|k| k.trim().is_empty());
            let hint = if no_key { " — held until an API key is set" } else { "" };
            app.log(format!("QRZ: {waiting} upload(s) waiting to be sent{hint}"));
        }
        app.qrz.set_key(app.cfg.qrz_api_key.as_deref());
        app
    }

    pub fn log(&mut self, msg: String) {
        self.log_file(&msg);
        self.event_log
            .push(format!("{} {msg}", Utc::now().format("%H:%M:%S")));
        if self.event_log.len() > MAX_LOG {
            let n = self.event_log.len() - MAX_LOG;
            self.event_log.drain(..n);
        }
    }

    /// Append a line to the persistent event log only (not shown in the TUI).
    fn log_file(&mut self, msg: &str) {
        if let Some(f) = self.event_file.as_mut() {
            f.write(msg);
        }
    }

    fn cur_band(&self) -> &'static str {
        freq_to_band(self.radio_state.dial_freq_hz)
    }

    fn is_busy(&self) -> bool {
        self.queue.active_call.is_some()
            || self.tx_in_progress
            || matches!(
                self.qso.stage,
                QsoStage::Calling | QsoStage::ReportSent | QsoStage::RReportSent | QsoStage::Rr73Sent
            )
            || (self.qso.stage == QsoStage::Completed && self.qso.tx_enabled)
            || self.holding_for_final()
    }

    /// True while we are waiting (briefly) for the DX's closing message after our RR73.
    fn holding_for_final(&self) -> bool {
        self.awaiting_final
            .is_some_and(|t| t.elapsed() < FINAL_WAIT)
            && !self.qso.dx_call.is_empty()
            && !self.qso.logged_current_dx
    }

    fn is_queued(&self, call: &str) -> bool {
        self.queue
            .queues
            .values()
            .any(|l| l.iter().any(|e| e.call == call))
    }

    // ------------------------------------------------------------------ tick

    pub fn tick(&mut self) {
        self.drain_radio_events();
        self.check_tx_safety();
        for msg in crate::panics::take() {
            self.log(format!("INTERNAL ERROR: {msg}"));
            self.status_msg = Some("Internal error — see event log".into());
        }

        let clock = SlotClock::now(self.mode);
        if let Some(job) = self.dsp.poll_slot_rollover(clock, self.radio_state.dial_freq_hz) {
            let slot = job.utc_sec;
            self.tx_rows_ahead = 0;
            if self.decoder.submit(job) {
                self.decode_pending = Some(slot);
            } else {
                self.decode_pending = None;
                self.log("decoder busy — slot dropped".into());
            }
        }

        self.check_band_change();

        while let Ok(batch) = self.decoder.result_rx.try_recv() {
            if self.decode_pending == Some(batch.utc_sec) {
                self.decode_pending = None;
            }
            // A decode that was still running when the band changed belongs to the old band.
            let band = freq_to_band(batch.dial_freq_hz);
            if self.last_band != "ANY" && band != self.last_band {
                continue;
            }
            self.process_batch(batch);
        }

        if let Some(t) = self.awaiting_final {
            if self.qso.logged_current_dx || self.qso.dx_call.is_empty() {
                self.awaiting_final = None;
            } else if t.elapsed() >= FINAL_WAIT {
                self.awaiting_final = None;
                let dx = self.qso.dx_call.clone();
                self.log(format!("No 73 from {dx} after our RR73 — QSO not logged"));
                self.try_queue_pick();
            }
        }

        for call in self.am.prune(Instant::now()) {
            self.log(format!("AM: {call} gave up (no answer for 5 min)"));
        }
        self.sort_am();
        self.check_run_watchdog();
        self.release_band_hold();
        if self.focused == Pane::Answering && self.am.is_empty() && self.run.is_none() {
            self.focused = Pane::Queue;
        }
        self.try_answering_machine();

        for msg in self.queue.prune_entries(crate::pskreporter::unix_now() as u64) {
            self.log(format!("QUEUE: {msg}"));
            self.state_dirty = true;
        }

        self.drain_heard();

        while let Ok(res) = self.psk.result_rx.try_recv() {
            if res.ok {
                self.log(format!("PSK Reporter: {}", res.detail));
            } else {
                self.log(format!("PSK Reporter failed: {}", res.detail));
            }
        }

        // The key can change at any time (`:qrz-key`).
        self.qrz.set_key(self.cfg.qrz_api_key.as_deref());
        while let Ok(res) = self.qrz.result_rx.try_recv() {
            if let Some((_, b)) = self.logged.as_mut() {
                if b.call.eq_ignore_ascii_case(&res.call) && b.band == res.band && b.mode == res.mode {
                    b.qrz = match res.outcome {
                        QrzOutcome::Uploaded => QrzStatus::Ok,
                        QrzOutcome::Retrying | QrzOutcome::KeyRefused => QrzStatus::Pending,
                        QrzOutcome::Failed => QrzStatus::Failed,
                    };
                }
            }
            if res.outcome == QrzOutcome::KeyRefused {
                self.status_msg = Some("QRZ key refused — set a new one with :qrz-key".into());
            }
            let (call, detail) = (res.call, res.detail);
            self.log(match res.outcome {
                QrzOutcome::Uploaded if res.retried => {
                    format!("QRZ: uploaded {call} after retrying ({detail})")
                }
                QrzOutcome::Uploaded => format!("QRZ: uploaded {call} ({detail})"),
                QrzOutcome::Retrying => {
                    format!("QRZ: {call} queued for retry ({detail})")
                }
                QrzOutcome::KeyRefused => format!(
                    "QRZ refused the API key ({detail}) — {} upload(s) held until a new key is set (:qrz-key)",
                    self.qrz.pending_count()
                ),
                QrzOutcome::Failed => {
                    format!("QRZ upload failed for {call}: {detail} — not retried (still in the ADIF log)")
                }
            });
        }

        // Don't wait forever for a reply slot that never gets decoded (no audio, dropped slot).
        let timeout = std::time::Duration::from_secs_f32(self.mode.period_seconds() * 2.0 + 5.0);
        if self.reply_due.is_some_and(|t| t.elapsed() > timeout) {
            self.reply_window_closed();
        }
        if self.reply_due.is_none() {
            if let Some(QueueAction::HaltAndRotate { reason }) = self
                .queue
                .check_silence_watchdog(self.tx_in_progress, Instant::now())
            {
                self.on_halt_and_rotate(reason);
            }
        }

        self.maybe_start_tx(clock);

        self.check_tx_overrun(clock);

        self.clamp_selections();
        if self.state_dirty {
            self.save_state();
        }
    }

    /// The radio never reported the end of a transmission: tell it to unkey. Forgetting
    /// about it here would leave it keyed with power/SWR monitoring switched off.
    fn check_tx_overrun(&mut self, clock: SlotClock) {
        let Some(i) = self.last_tx_slot_index.filter(|_| self.tx_in_progress) else {
            return;
        };
        // Slot numbers restart at UTC midnight.
        let per_day = (86_400.0 / f64::from(self.mode.period_seconds())).round() as u64;
        if (clock.slot_index + per_day).saturating_sub(i) % per_day <= 1 {
            return;
        }
        self.radio.send(RadioCommand::AbortTx);
        self.tx_in_progress = false;
        self.tx_is_courtesy_73 = false;
        self.tx_sent = None;
        self.log("SAFETY: transmission overran its slot — unkey sent to radio".into());
    }

    /// Change the dial: show it at once and hold it until the radio catches up.
    fn command_freq(&mut self, hz: u64) {
        self.radio_state.dial_freq_hz = hz;
        self.qsy = Some((hz, Instant::now()));
        self.radio.send(RadioCommand::SetFreq(hz));
    }

    /// Reports queued before our QSY still carry the old frequency; taking them would look
    /// like two more band changes (and clear the queue).
    fn apply_radio_state(&mut self, mut s: crate::radio::RadioState) {
        if let Some((hz, at)) = self.qsy {
            if s.dial_freq_hz == hz || at.elapsed() > QSY_SETTLE {
                self.qsy = None;
            } else {
                s.dial_freq_hz = hz;
            }
        }
        self.radio_state = s;
    }

    fn drain_radio_events(&mut self) {
        while let Ok(evt) = self.radio.evt_rx.try_recv() {
            match evt {
                RadioEvent::StateChanged(s) => self.apply_radio_state(s),
                RadioEvent::RxAudio { samples, sample_rate } => {
                    self.dsp.push_rx_audio(&samples, sample_rate)
                }
                RadioEvent::TxStarted => self.tx_in_progress = true,
                RadioEvent::TxFinished => self.on_tx_finished(),
                RadioEvent::TxAborted => self.on_tx_aborted(),
                RadioEvent::Log(m) => self.log(m),
            }
        }
    }

    /// The message did not go out whole: don't advance or log the QSO on it. The same
    /// message is tried again in our next slot.
    fn on_tx_aborted(&mut self) {
        if !std::mem::take(&mut self.tx_in_progress) {
            return;
        }
        self.tx_sent = None;
        self.tx_is_courtesy_73 = false;
        self.tx_is_id = false;
        self.log("TX did not complete — not counted".into());
    }

    fn on_tx_finished(&mut self) {
        let was = self.tx_in_progress;
        self.tx_in_progress = false;
        if !was {
            return;
        }
        let peak = std::mem::take(&mut self.tx_peak_watts).max(self.radio_state.tx_power_w.unwrap_or(0.0));
        if peak > 0.0 {
            self.last_tx_watts = peak;
        }
        // A transmission finished within limits: forget earlier back-offs.
        self.safety_backoffs = 0;
        if self.radio_state.tx_power_w.is_some() || self.radio_state.tx_swr.is_some() {
            let pwr = self
                .radio_state
                .tx_power_w
                .map(|w| format!("{w:.1}W"))
                .unwrap_or_else(|| "--W".into());
            let swr = self
                .radio_state
                .tx_swr
                .map(|s| format!("SWR {s:.2}:1"))
                .unwrap_or_else(|| "SWR --".into());
            let warn = if self.radio_state.tx_swr.unwrap_or(1.0) >= 2.5 {
                " [HIGH SWR!]"
            } else {
                ""
            };
            let temp = self
                .radio_state
                .pa_temp_c
                .map(|t| format!("  PA {t:.0}°C"))
                .unwrap_or_default();
            self.log(format!("TX meter: {pwr}  {swr}{temp}{warn}"));
        }
        if std::mem::take(&mut self.tx_is_id) {
            self.last_id = Some(Instant::now());
            return;
        }
        let sent = self.tx_sent.take();
        if matches!(sent, Some((crate::qso::TxSlot::Tx6, ..))) {
            self.note_cq_sent();
        }
        if let Some((crate::qso::TxSlot::Tx2 | crate::qso::TxSlot::Tx3, dx, report)) = &sent {
            self.qso.note_report_sent(dx, *report, self.radio_state.dial_freq_hz);
        }
        if std::mem::take(&mut self.tx_is_courtesy_73) {
            return;
        }
        // A decode can move the QSO on while we are still transmitting (their R-report
        // arrives during our Tx2). The new message has not gone out, so don't complete it.
        if sent.is_some_and(|(slot, dx, _)| slot != self.qso.active_tx || dx != self.qso.dx_call) {
            return;
        }
        let sent_rr73 = self.qso.active_tx == crate::qso::TxSlot::Tx4
            && self.qso.stage == QsoStage::Rr73Sent;
        self.qso.on_tx_slot_completed();
        if sent_rr73 && !self.qso.logged_current_dx {
            // Reports exchanged both ways and our RR73 is out: the QSO is complete.
            // Log now rather than waiting for a 73 that many stations never send.
            let (dial, mode) = (self.radio_state.dial_freq_hz, self.mode);
            if let Some(rec) = self.qso.log_if_reports_exchanged(dial, mode) {
                self.record_logged_qso(rec);
            } else {
                // No report from them (unusual): fall back to waiting for their closing message.
                self.awaiting_final = Some(Instant::now());
                let dx = self.qso.dx_call.clone();
                self.log(format!("RR73 sent to {dx} — waiting for their 73/RR73 to log"));
            }
        }
        if self.qso.stage == QsoStage::Completed && !self.qso.tx_enabled {
            self.queue.clear_active();
        }
        if self.preempt_for_am() {
            return;
        }
        self.queue.on_tx_turn_completed();
        // Their answer comes in the next slot: judge limits once that has been decoded.
        self.reply_due = Some(Instant::now());
        self.try_queue_pick();
    }

    /// The slot that could have answered our last transmission has been handled: apply
    /// the TX-turn limits if nothing moved the QSO on.
    fn reply_window_closed(&mut self) {
        if self.reply_due.take().is_none() {
            return;
        }
        let dx = self.qso.dx_call.clone();
        if let Some(reason) = self.qso.give_up_if_exhausted() {
            self.log(format!("QSO: {reason}"));
            self.status_msg = Some(reason);
            if self.queue.active_call.is_some() {
                self.queue.skip_active();
            }
            let e = self.gave_up.entry(dx.clone()).or_insert((0, Instant::now()));
            if e.1.elapsed() >= GAVE_UP_HOLD {
                e.0 = 0;
            }
            *e = (e.0.saturating_add(1), Instant::now());
            self.return_to_am(&dx);
            self.resume_operating_state();
        } else if let Some(QueueAction::HaltAndRotate { reason }) = self.queue.check_turn_limit() {
            self.on_halt_and_rotate(reason);
        }
    }

    fn on_halt_and_rotate(&mut self, reason: String) {
        self.log(format!("WATCHDOG: {reason} — halting TX, rotating"));
        self.halt_tx_now();
        self.qso.clear_dx();
        self.try_queue_pick();
    }

    /// The operator wants silence: stop now and stay stopped until they resume.
    fn halt_by_operator(&mut self) {
        self.end_wind_down();
        self.halt_tx_now();
        self.operator_halt = true;
        self.return_to_cq = false;
        self.pending_73.clear();
    }

    /// The operator asked to transmit again.
    fn resume_tx(&mut self) {
        self.end_wind_down();
        self.operator_halt = false;
        self.idle_since = None;
    }

    /// Arming the queue also lifts a halt; a QSO left half-done by the halt is dropped
    /// so it can't hold the queue up.
    fn arm_queue(&mut self) {
        if self.operator_halt && !self.qso.tx_enabled && self.queue.active_call.is_none() {
            self.qso.clear_dx();
        }
        self.resume_tx();
        self.queue.armed = true;
    }

    /// Lock out TX if the PA is over its temperature limit. Checked whenever we are
    /// transmitting or about to, with no key-down grace and no drive back-off: a hot PA
    /// needs rest, not a lower setting.
    fn check_pa_temp(&mut self) {
        let max = self.cfg.max_pa_temp;
        if max <= 0.0 || !(self.tx_in_progress || self.qso.tx_enabled || self.queue.armed) {
            return;
        }
        if let Some(t) = self.radio_state.pa_temp_c.filter(|t| *t > max) {
            self.trip_tx_safety(format!("PA temperature {t:.0}°C exceeds limit {max:.0}°C"));
        }
    }

    /// Abort and lock out TX if measured power/SWR exceed the configured limits.
    fn check_tx_safety(&mut self) {
        self.check_pa_temp();
        if self.tx_in_progress {
            self.tx_peak_watts = self.tx_peak_watts.max(self.radio_state.tx_power_w.unwrap_or(0.0));
        }
        if !self.tx_in_progress {
            self.tx_active_since = None;
            self.end_power_spike();
            return;
        }
        let since = *self.tx_active_since.get_or_insert_with(Instant::now);
        // Ignore the key-down transient while the radio ramps up.
        if since.elapsed() < TX_SAFETY_GRACE {
            return;
        }
        let (max_w, max_swr) = (self.cfg.max_tx_watts, self.cfg.max_swr);
        let mut reason = None;
        if max_w > 0.0 {
            match self.radio_state.tx_power_w.filter(|w| *w > max_w) {
                Some(w) if w >= max_w * POWER_HARD_FACTOR => {
                    self.over_power = None;
                    reason = Some(format!("power {w:.1}W exceeds limit {max_w:.1}W"));
                }
                Some(w) => {
                    let (since, peak) = self.over_power.get_or_insert((Instant::now(), w));
                    *peak = peak.max(w);
                    // The second is counted from when the radio has settled.
                    let settled = self.power_set_at.map(|t| t + POWER_SETTLE);
                    let from = settled.map_or(*since, |t| t.max(*since));
                    if Instant::now().saturating_duration_since(from) >= POWER_SUSTAIN {
                        let (peak, held) = (*peak, since.elapsed().as_secs_f32());
                        self.over_power = None;
                        reason = Some(format!("power {peak:.1}W exceeds limit {max_w:.1}W for {held:.1}s"));
                    }
                }
                None => self.end_power_spike(),
            }
        }
        if reason.is_none() && max_swr > 0.0 {
            if let Some(s) = self.radio_state.tx_swr.filter(|s| *s > max_swr) {
                reason = Some(format!("SWR {s:.2}:1 exceeds limit {max_swr:.2}:1"));
            }
        }
        if let Some(r) = reason {
            self.safety_overage(r);
        }
    }

    /// Power came back under the limit (or TX ended) before it had to be acted on.
    fn end_power_spike(&mut self) {
        if let Some((since, peak)) = self.over_power.take() {
            let (held, max) = (since.elapsed().as_secs_f32(), self.cfg.max_tx_watts);
            self.log_file(&format!("power spike: peak {peak:.1}W for {held:.2}s (limit {max:.1}W) — no cut"));
        }
    }

    /// First try to resolve an overage by lowering drive (5% x up to 3); only then lock out.
    fn safety_overage(&mut self, reason: String) {
        let drive = self.radio_state.tx_drive_pct;
        if self.safety_backoffs >= SAFETY_BACKOFF_TRIES || drive.map_or(true, |d| d == 0) {
            let n = self.safety_backoffs;
            let r = if n > 0 {
                format!("{reason} (still over after {n} drive cut(s) of {SAFETY_BACKOFF_STEP}%)")
            } else {
                reason
            };
            self.trip_tx_safety(r);
            return;
        }
        let new = drive.unwrap_or(0).saturating_sub(SAFETY_BACKOFF_STEP);
        self.safety_backoffs += 1;
        // Abort this transmission but leave TX enabled so the next slot retries at lower power.
        let was_enabled = self.qso.tx_enabled;
        self.halt_tx_now();
        self.qso.tx_enabled = was_enabled;
        self.tx_active_since = None;
        self.set_radio_power(new);
        let msg = format!(
            "SAFETY: {reason} — drive cut to {new}% (try {}/{})",
            self.safety_backoffs, SAFETY_BACKOFF_TRIES
        );
        self.log(msg.clone());
        self.status_msg = Some(msg);
    }

    fn trip_tx_safety(&mut self, reason: String) {
        self.halt_tx_now();
        self.qso.tx_enabled = false;
        self.queue.armed = false;
        self.queue.clear_active();
        self.pending_73.clear();
        self.stop_run();
        self.return_to_cq = false;
        self.tx_is_courtesy_73 = false;
        self.tx_active_since = None;
        self.safety_backoffs = 0;
        self.log(format!("SAFETY: TX stopped — {reason}"));
        self.status_msg = Some(format!("TX LOCKOUT: {reason} (press T or :safety reset to re-enable)"));
        self.tx_lockout = Some(reason);
        self.safety_alert_at = Some(Instant::now());
        self.safety_alert_dismissed = false;
        // Audible alert (terminal bell) so a trip is noticed even when not watching the screen.
        let _ = std::io::stdout().write_all(b"\x07");
        let _ = std::io::stdout().flush();
    }

    /// Seconds without a key press, while the Run timeout pop-up should show.
    fn idle_alert(&self) -> Option<u64> {
        self.idle_since.filter(|_| self.operator_halt && self.run.is_some()).map(|t| t.elapsed().as_secs())
    }

    fn safety_popup_visible(&self) -> bool {
        self.tx_lockout.is_some() && !self.safety_alert_dismissed
    }

    fn halt_tx_now(&mut self) {
        self.qso.halt_tx();
        self.radio.send(RadioCommand::AbortTx);
        self.tx_in_progress = false;
        // Whatever was on the air never completed.
        self.tx_is_courtesy_73 = false;
        self.tx_is_id = false;
        self.tx_sent = None;
        self.reply_due = None;
    }

    /// Start (or resume) a QSO with a caller from the answering machine.
    fn answer_caller(&mut self, e: crate::answering::AmEntry) {
        let (dial, mode) = (self.radio_state.dial_freq_hz, self.mode);
        let rec = self
            .qso
            .on_directed_to_me(&e.call, &e.payload, e.snr, e.freq_hz, e.is_even, dial, mode);
        if self.qso.dx_call.eq_ignore_ascii_case(&e.call) {
            if e.repeat {
                self.qso.logged_current_dx = true;
            }
            self.queue.on_directed_to_me(&e.call, Instant::now());
            self.am_active = Some(e.clone());
        }
        let msg = format!(
            "AM: answering {} ({}, called {}x) -> {}",
            e.call,
            e.kind(),
            e.count,
            self.qso.current_tx_message()
        );
        self.log(msg.clone());
        self.status_msg = Some(msg);
        if let Some(rec) = rec {
            self.record_logged_qso(rec);
        }
    }

    /// The QSO with `call` ran out of TX turns: if it came from the answering machine,
    /// list it again for the rest of its time.
    fn return_to_am(&mut self, call: &str) {
        let Some(e) = self.am_active.take() else { return };
        if !e.call.eq_ignore_ascii_case(call)
            || self.am.disabled
            || e.last_heard.elapsed() >= crate::answering::AM_TTL
        {
            return;
        }
        self.log(format!("AM: {} back on the answering machine — will retry when they call again", e.call));
        self.am.give_back(e);
    }

    /// A caller waiting on the answering machine beats a queue call nobody has answered yet:
    /// after that call turn, drop it and answer the caller. A QSO in progress is left alone.
    fn preempt_for_am(&mut self) -> bool {
        let dx = self.qso.dx_call.clone();
        let unanswered = self.qso.stage == QsoStage::Calling
            && self.queue.active_call.as_deref() == Some(dx.as_str())
            && !self.queue.active_heard_reply
            && !self.queue.active_is_callback;
        let band = self.cur_band();
        let waiting = self
            .am
            .entries
            .iter()
            .any(|e| !e.tried && (e.repeat || !self.queue.was_worked_today(&e.call, band)));
        if !unanswered || !waiting || self.winding_down.is_some() || self.operator_halt || self.am.disabled || self.tx_lockout.is_some() || !self.qso.auto_seq {
            return false;
        }
        self.log(format!("AM: caller waiting — leaving {dx} to answer it"));
        self.queue.clear_active();
        self.qso.halt_tx();
        self.qso.clear_dx();
        self.try_answering_machine()
    }

    /// Answer the best waiting caller if we are free. Takes priority over the call queue.
    fn try_answering_machine(&mut self) -> bool {
        if self.am.is_empty()
            || self.winding_down.is_some()
            || self.cq_break()
            || self.operator_halt
            || self.am.disabled
            || self.tx_lockout.is_some()
            || !self.qso.auto_seq
            || self.is_busy()
        {
            return false;
        }
        while let Some(e) = self.am.take_best() {
            if !e.repeat && self.queue.was_worked_today(&e.call, self.cur_band()) {
                self.log_file(&format!("AM: dropping {} (already worked today)", e.call));
                continue;
            }
            self.answer_caller(e);
            return true;
        }
        false
    }

    fn try_queue_pick(&mut self) {
        if self.operator_halt || self.winding_down.is_some() || self.tx_lockout.is_some() {
            return;
        }
        if self.try_answering_machine() {
            return;
        }
        if self.run.is_some() {
            self.run_next_cq();
            return;
        }
        let busy = self.is_busy();
        // A pick can reorder the queue (Random sort): keep the same entry selected.
        let selected = self.selected_queue_call();
        let picked = self.queue.try_pick_next(
            self.cur_band(),
            mode_name(self.mode),
            busy,
            Instant::now(),
        );
        if let Some(QueueAction::ReplyToCq { cq, reason, .. }) = picked {
            self.log(format!("QUEUE: replying to {} ({reason})", cq.call));
            self.start_reply(&cq);
            if let Some(sel) = selected {
                let pos = self.queue_rows()
                    .iter()
                    .position(|(k, e)| *k == sel.0 && e.call == sel.1);
                if let Some(i) = pos {
                    self.queue_sel = i;
                }
            }
        }
    }

    fn start_reply(&mut self, cq: &RecentCq) {
        self.qso
            .start_reply_to_cq(&cq.call, cq.grid.as_deref(), cq.snr, cq.df, cq.is_even);
    }

    /// Process one decoded slot: classify rows, feed queue + QSO sequencer, log QSOs.
    pub fn process_batch(&mut self, batch: DecodeBatch) {
        let band = freq_to_band(batch.dial_freq_hz);
        let mode_s = mode_name(batch.mode);
        let my = self.cfg.normalized_call();
        let now = Instant::now();
        let prev_len = self.decodes.len();
        let at_newest = self.is_at_newest_decode();

        for d in &batch.decodes {
            let parsed = parse_ft8_message(&d.message);
            match &parsed {
                ParsedMessage::Cq { call: c, grid: g, .. } if *c != my => {
                    self.queue.observe(c, d.snr_db, g.as_deref());
                    self.queue.note_stage(c, 5, now); // calling CQ: free right now
                }
                ParsedMessage::Directed { from, payload, .. } if *from != my => {
                    let g = match payload {
                        DirectedPayload::Grid(g) => Some(g.as_str()),
                        _ => None,
                    };
                    self.queue.observe(from, d.snr_db, g);
                    let stage = match payload {
                        DirectedPayload::SeventyThree => 4,
                        DirectedPayload::Rr73 => 3,
                        DirectedPayload::Rrr => 2,
                        DirectedPayload::RReport(_) => 1,
                        _ => 0,
                    };
                    self.queue.note_stage(from, stage, now);
                }
                _ => {}
            }
            if self.cfg.psk_reporter {
                self.report_spot(&parsed, &my, d.snr_db, d.freq_hz, &batch);
            }
            let mut kind = DecodeKind::Normal;
            let mut call = None;
            let mut grid = None;

            match &parsed {
                ParsedMessage::Cq { directive, call: c, grid: g } => {
                    call = Some(c.clone());
                    grid = g.clone();
                    kind = if self.is_queued(c) {
                        DecodeKind::QueuedMatch
                    } else if self.queue.was_worked_today(c, band) {
                        DecodeKind::WorkedBefore
                    } else {
                        DecodeKind::Cq
                    };
                    if *c != my {
                        self.queue.on_decode_cq(
                            c,
                            g.clone(),
                            directive.clone(),
                            d.message.clone(),
                            d.snr_db,
                            d.dt_seconds,
                            d.freq_hz,
                            band,
                            mode_s,
                            batch.is_even,
                            now,
                        );
                    }
                }
                ParsedMessage::Directed { to, from, payload } => {
                    call = Some(from.clone());
                    if let DirectedPayload::Grid(g) = payload {
                        grid = Some(g.clone());
                    }
                    if *to == my && *from != my {
                        kind = DecodeKind::DirectedToMe;
                        self.handle_directed_to_me(from, payload, d.snr_db, d.freq_hz, &batch, now);
                    } else if self.is_queued(from) {
                        kind = DecodeKind::QueuedMatch;
                    }
                    if self.queue.hunt && *from != my {
                        self.queue.on_decode_heard(
                            from,
                            grid.clone(),
                            d.message.clone(),
                            d.snr_db,
                            d.dt_seconds,
                            d.freq_hz,
                            band,
                            mode_s,
                            batch.is_even,
                            now,
                        );
                    }
                }
                ParsedMessage::FreeText(_) => {}
            }

            self.decodes.push(DecodeRow {
                utc_hhmmss: hhmmss(batch.utc_sec),
                snr_db: d.snr_db,
                dt_s: d.dt_seconds,
                freq_hz: d.freq_hz,
                message: d.message.clone(),
                kind,
                is_even: batch.is_even,
                call,
                grid,
            });
        }
        let added = self.decodes.len().saturating_sub(prev_len);
        // A late decode: keep the list in slot order, ahead of what we sent meanwhile.
        let ahead = std::mem::take(&mut self.tx_rows_ahead).min(prev_len);
        if ahead > 0 {
            self.decodes[prev_len - ahead..].rotate_left(ahead);
        }
        self.trim_decodes(at_newest, added);
        // Once per slot (every 15 s in FT8): re-analyze and offer a fresh clear TX frequency.
        self.rec_tx_freq = self.compute_recommended_tx_freq();
        // A slot of the other parity was the chance to answer our last transmission.
        if batch.is_even != self.qso.tx_even && !self.tx_in_progress {
            // Answers to an interval CQ are in: go back to the answering machine.
            if let Some(r) = &mut self.run {
                r.cq_listen = false;
            }
            self.reply_window_closed();
        }
        self.try_queue_pick();
    }

    /// Queue the transmitting station of a decoded message for PSK Reporter.
    fn report_spot(
        &self,
        parsed: &ParsedMessage,
        my: &str,
        snr: i32,
        freq: f32,
        batch: &DecodeBatch,
    ) {
        let (call, grid) = match parsed {
            ParsedMessage::Cq { call, grid, .. } => (call, grid.clone()),
            ParsedMessage::Directed { from, payload, .. } => (
                from,
                match payload {
                    DirectedPayload::Grid(g) => Some(g.clone()),
                    _ => None,
                },
            ),
            ParsedMessage::FreeText(_) => return,
        };
        if call == my || call.contains('<') || call.is_empty() {
            return;
        }
        self.psk.submit(Spot {
            call: call.clone(),
            grid,
            freq_hz: batch.dial_freq_hz + freq.max(0.0) as u64,
            snr_db: snr,
            mode: mode_name(batch.mode).to_string(),
            heard_unix: unix_now(),
        });
    }

    fn handle_directed_to_me(
        &mut self,
        from: &str,
        payload: &DirectedPayload,
        snr: i32,
        freq: f32,
        batch: &DecodeBatch,
        now: Instant,
    ) {
        // Some programs answer a compound call with no grid: still a call to us.
        let payload = match payload {
            DirectedPayload::Other(s) if s.is_empty() && ft8_queue_engine::is_compound(&self.cfg.normalized_call()) => {
                &DirectedPayload::Grid(String::new())
            }
            p => p,
        };
        // Answering machine: park callers we cannot take right now.
        if crate::answering::AnsweringMachine::is_call(payload) && !self.am.disabled {
            let is_cur = self.qso.dx_call.eq_ignore_ascii_case(from);
            let qso_busy = !self.qso.dx_call.is_empty()
                && !matches!(
                    self.qso.stage,
                    QsoStage::CallingCq | QsoStage::Idle | QsoStage::Completed
                );
            // Whoever answers an interval CQ joins the line behind the same ordering.
            let cq_break = self.cq_break();
            let worked = self.queue.was_worked_today(from, self.cur_band());
            let again = self.logged_just_now(from);
            if cq_break && worked && !again && !self.am.is_empty() {
                return;
            }
            if !is_cur
                && (cq_break
                    || qso_busy
                    || self.is_busy()
                    || self.tx_lockout.is_some()
                    || self.operator_halt
                    || self.winding_down.is_some())
                && (!worked || again)
            {
                self.qso.remember_received(from, payload, batch.dial_freq_hz);
                let is_new = self.am.observe(from, payload, snr, freq, batch.is_even, now);
                if again {
                    self.am.mark_repeat(from);
                }
                let why = if cq_break { "interval CQ".to_string() } else { format!("busy with {}", self.qso.dx_call) };
                self.log_file(&format!("AM: {from} {snr:+} dB {payload:?} ({why})"));
                if is_new {
                    let note = if again { " again, already logged" } else { "" };
                    self.log(format!("AM: {from} is calling us{note} — on the answering machine ({})", self.am.len()));
                }
                return;
            }
        }
        if self.winding_down.is_some()
            && crate::answering::AnsweringMachine::is_call(payload)
            && !self.qso.dx_call.eq_ignore_ascii_case(from)
        {
            return;
        }
        if crate::answering::AnsweringMachine::is_call(payload)
            && !self.qso.dx_call.eq_ignore_ascii_case(from)
            && self.gave_up.get(from).is_some_and(|(n, at)| *n >= MAX_GIVE_UPS && at.elapsed() < GAVE_UP_HOLD)
        {
            self.log_file(&format!("ignoring {from}: gave up on them {MAX_GIVE_UPS} times recently"));
            return;
        }
        let before = format!(
            "stage={:?} dx={} rcvd={:?}",
            self.qso.stage, self.qso.dx_call, self.qso.rst_rcvd
        );
        self.log_file(&format!("RX to me from {from} {snr:+} dB: {payload:?} [{before}]"));
        // A logged station repeating its R-report gets another RR73, not a second log entry.
        let repeat = !self.qso.dx_call.eq_ignore_ascii_case(from)
            && (self.logged_just_now(from)
                || (matches!(payload, DirectedPayload::RReport(_))
                    && self.queue.was_worked_today(from, self.cur_band())));
        let rec = self.qso.on_directed_to_me(
            from,
            payload,
            snr,
            freq,
            batch.is_even,
            batch.dial_freq_hz,
            batch.mode,
        );
        if repeat && self.qso.dx_call == from {
            self.qso.logged_current_dx = true;
        }
        if self.operator_halt {
            // Record what they sent (and log a completion), but don't turn TX back on.
            self.qso.tx_enabled = false;
        }
        if self.qso.dx_call == from {
            if self.qso.tx_enabled {
                self.queue.on_directed_to_me(from, now);
            } else if self.qso.stage == QsoStage::Completed
                && self.queue.active_call.as_deref() == Some(from)
            {
                // Their closing 73: nothing left to send, so free the queue.
                self.queue.clear_active();
            }
            // Keep the answering-machine record current, including a listed caller we
            // are now working because they called while we were free.
            if let Some(e) = self.am.take(from) {
                self.am_active = Some(e);
            }
            if let Some(e) = self.am_active.as_mut().filter(|e| e.call.eq_ignore_ascii_case(from)) {
                if crate::answering::AnsweringMachine::is_call(payload) {
                    e.payload = payload.clone();
                    e.snr = snr;
                    e.freq_hz = freq;
                    e.is_even = batch.is_even;
                    e.last_heard = now;
                }
            }
        } else if matches!(
            payload,
            DirectedPayload::Rrr | DirectedPayload::Rr73 | DirectedPayload::RReport(_)
        ) && self.queue.was_worked_today(from, self.cur_band())
        {
            // They never heard our 73 and we've moved on: owe them one more.
            let even = !batch.is_even;
            let sent = self.courtesy_counts.get(from).copied().unwrap_or(0);
            if !self.operator_halt
                && sent < MAX_COURTESY_73
                && !self.pending_73.iter().any(|(c, _)| c == from)
                && self.pending_73.len() < 4
            {
                self.courtesy_counts.insert(from.to_string(), sent + 1);
                self.log(format!("73 owed to {from} (repeated {})", match payload {
                    DirectedPayload::Rrr => "RRR",
                    DirectedPayload::Rr73 => "RR73",
                    _ => "R-report",
                }));
                self.pending_73.push((from.to_string(), even));
            }
        }
        if let Some(rec) = rec {
            self.record_logged_qso(rec);
        } else if matches!(payload, DirectedPayload::Rrr | DirectedPayload::Rr73 | DirectedPayload::SeventyThree)
            && self.qso.dx_call == from
            && self.qso.stage == QsoStage::Completed
            && !self.qso.logged_current_dx
        {
            self.log(format!("{from} closed without reports exchanged — not logged"));
        }
    }

    /// Write a completed QSO to the ADIF log, mark it worked, announce it, and upload to QRZ.
    /// We logged this station on this band and mode only minutes ago.
    fn logged_just_now(&self, call: &str) -> bool {
        let key = (call.to_ascii_uppercase(), self.cur_band().to_ascii_uppercase(), mode_name(self.mode));
        self.just_logged.get(&key).is_some_and(|t| t.elapsed() < REPEAT_WINDOW)
    }

    fn record_logged_qso(&mut self, mut rec: AdifRecord) {
        let key = (rec.call.to_ascii_uppercase(), rec.band.to_ascii_uppercase(), mode_name(self.mode));
        self.just_logged.insert(key, Instant::now());
        if let Some(r) = &mut self.run {
            r.since_cq_qsos = r.since_cq_qsos.saturating_add(1);
        }
        // Note the radio drive setting in the log comment (also goes to QRZ).
        let watts = (self.last_tx_watts >= 0.5).then(|| format!("{:.0}", self.last_tx_watts));
        let power: Vec<String> = [
            watts.as_ref().map(|w| format!("{w}W")),
            self.radio_state.tx_drive_pct.map(|p| format!("{p}%")),
        ]
        .into_iter()
        .flatten()
        .collect();
        if !power.is_empty() {
            rec.comment = format!("{} | PWR {}", rec.comment, power.join(" "));
        }
        if let Some(w) = watts {
            rec.extra.push(("TX_PWR".into(), w));
        }
        let activating = crate::logbook::activation_ref(&self.cfg.adif).is_some()
            || crate::logbook::activation_event(&self.cfg.adif).is_some();
        if activating {
            let c = &self.cfg;
            for (tag, value) in [("MY_STATE", &c.my_state), ("MY_CNTY", &c.my_cnty), ("MY_RIG", &c.my_rig), ("MY_ANTENNA", &c.my_antenna)] {
                if !value.is_empty() {
                    rec.extra.push((tag.into(), value.clone()));
                }
            }
        }
        if let Some(park) = crate::logbook::activation_ref(&self.cfg.adif) {
            (rec.my_sig, rec.my_sig_info) = ("POTA".into(), park);
        } else if let Some(event) = crate::logbook::activation_event(&self.cfg.adif) {
            rec.my_sig = event.name;
            // Who operated and from where, readable in any logger.
            rec.comment = format!(
                "{} | OP {} | GRID {}",
                rec.comment,
                self.cfg.home_call(),
                self.cfg.normalized_grid()
            );
        }
        // Contacts under an event call are the event's: not ours for awards or QRZ.
        let event_call = self.cfg.normalized_call() != self.cfg.home_call();
        if event_call {
            rec.operator = self.cfg.home_call();
        }
        // An event's log goes to its organisers: nothing is sent off unasked, and
        // QRZ would refuse a contact made under another call.
        let no_upload = event_call
            || (!self.cfg.event_upload && crate::logbook::activation_event(&self.cfg.adif).is_some());
        match append_adif_record(&self.cfg.adif, &rec) {
            Ok(()) => {
                let grid = Some(rec.grid.as_str())
                    .filter(|g| !g.is_empty())
                    .or_else(|| self.queue.recent_cqs.get(&rec.call)?.grid.as_deref())
                    .map(str::to_string);
                if !event_call {
                    self.queue.worked_awards.add(&rec.call, grid.as_deref(), &rec.band, &rec.qso_date);
                }
                self.session.push((self.cfg.normalized_call(), rec.band.clone()));
                self.log_total += 1;
                let has_key = !no_upload
                    && self
                        .cfg
                        .qrz_api_key
                        .as_deref()
                        .is_some_and(|k| !k.trim().is_empty());
                self.logged = Some((
                    Instant::now(),
                    LoggedBanner {
                        call: rec.call.clone(),
                        grid: rec.grid.clone(),
                        band: rec.band.clone(),
                        mode: rec.mode.clone(),
                        rst_sent: rec.rst_sent.clone(),
                        rst_rcvd: rec.rst_rcvd.clone(),
                        age_ms: 0,
                        qrz: if has_key { QrzStatus::Pending } else { QrzStatus::Off },
                    },
                ));
            }
            Err(e) => {
                self.log(format!("ADIF write failed: {e} — record is in the event log"));
                self.log_file(&format!("UNSAVED ADIF: {}", rec.format_line().trim_end()));
                self.status_msg = Some(format!("{} NOT saved to ADIF — see event log", rec.call));
            }
        }
        self.log_days.push(utc_day(&rec.qso_date));
        self.contact_times.push(Instant::now());
        self.queue.mark_worked(&rec.call, &rec.band, None);
        self.state_dirty = true;
        self.log(format!("QSO! {} {} {} logged", rec.call, rec.band, rec.mode));
        if let ModalState::Logbook { log_sel, .. } = self.modal {
            self.load_logbook(log_sel, None);
        }
        if let Some(key) = self
            .cfg
            .qrz_api_key
            .as_deref()
            .filter(|k| !k.trim().is_empty() && !no_upload)
        {
            self.qrz.set_key(Some(key));
            let call = rec.call.clone();
            if let Err(e) = self.qrz.submit(rec) {
                self.log(format!(
                    "QRZ: could not save the pending upload ({e}) — {call} is lost if you quit before it is sent"
                ));
            }
        }
    }

    fn is_at_newest_decode(&self) -> bool {
        if self.decodes.is_empty() {
            return true;
        }
        if self.cfg.invert_band_activity {
            self.decode_sel + 1 >= self.decodes.len()
        } else {
            self.decode_sel == 0
        }
    }

    /// Follow the newest decode again once the operator has left Band Activity, or has
    /// not touched a key for [`BAND_HOLD`].
    fn release_band_hold(&mut self) {
        if self.focused == Pane::BandActivity && self.last_key.elapsed() < BAND_HOLD {
            return;
        }
        if !self.is_at_newest_decode() {
            self.decode_sel = if self.cfg.invert_band_activity { self.decodes.len() - 1 } else { 0 };
        }
    }

    fn selected_decode(&self) -> Option<&DecodeRow> {
        let len = self.decodes.len();
        if len == 0 || self.decode_sel >= len {
            return None;
        }
        let idx = if self.cfg.invert_band_activity {
            self.decode_sel
        } else {
            len - 1 - self.decode_sel
        };
        self.decodes.get(idx)
    }

    fn trim_decodes(&mut self, follow_newest: bool, added: usize) {
        let mut drained = 0usize;
        if self.decodes.len() > MAX_DECODES {
            drained = self.decodes.len() - MAX_DECODES;
            self.decodes.drain(..drained);
        }
        if self.decodes.is_empty() {
            self.decode_sel = 0;
            return;
        }
        // A highlighted line that has aged out of the list has nothing left to hold the
        // view on: go back to the newest rather than sit at the oldest end for good.
        let dropped = match self.cfg.invert_band_activity {
            true => self.decode_sel < drained,
            false => self.decode_sel + added >= self.decodes.len(),
        };
        let follow_newest = follow_newest || dropped;
        if self.cfg.invert_band_activity {
            // Oldest at top (0), newest at bottom (len - 1)
            self.decode_sel = self.decode_sel.saturating_sub(drained);
            if follow_newest {
                self.decode_sel = self.decodes.len() - 1;
            }
        } else {
            // Newest at top (0), oldest at bottom (len - 1)
            if follow_newest {
                self.decode_sel = 0;
            } else {
                self.decode_sel += added;
            }
        }
    }

    fn maybe_start_courtesy_73(&mut self, clock: SlotClock) -> bool {
        if self.tx_lockout.is_some()
            || self.operator_halt
            || !self.tx_used
            || self.tx_in_progress
            || clock.elapsed_s >= TX_START_WINDOW_S
            || self.last_tx_slot_index == Some(clock.slot_index)
        {
            return false;
        }
        let Some(pos) = self.pending_73.iter().position(|(_, e)| *e == clock.is_even) else {
            return false;
        };
        let (dx, _) = self.pending_73.remove(pos);
        let msg = format!("{dx} {} 73", self.cfg.normalized_call());
        match encode_tx_audio(&msg, self.qso.tx_freq_hz, self.mode, self.tx_gain) {
            Ok(samples) => {
                self.radio.send(RadioCommand::TransmitAudio {
                    samples,
                    sample_rate: ft8_queue_engine::NATIVE_SAMPLE_RATE,
                });
                self.last_tx_slot_index = Some(clock.slot_index);
                self.tx_in_progress = true;
                self.tx_is_courtesy_73 = true;
                self.log(format!("TX 73 (courtesy) @ {:.0} Hz: {msg}", self.qso.tx_freq_hz));
                true
            }
            Err(e) => {
                self.log(format!("TX encode failed for '{msg}': {e}"));
                false
            }
        }
    }

    fn maybe_start_tx(&mut self, clock: SlotClock) {
        if self.tx_lockout.is_some()
            || self.operator_halt
            || !self.radio_state.connected
            || self.cur_band() == "ANY"
        {
            return;
        }
        // Decide what to send only once we have read what they just sent.
        if self.decode_pending.is_some() && clock.elapsed_s < DECODE_WAIT_S {
            return;
        }
        if self.maybe_start_courtesy_73(clock) {
            return;
        }
        // Out of turns: listen for the last answer instead of calling again.
        if self.qso.attempts_exhausted() || self.queue.turns_exhausted() {
            return;
        }
        // Only CQ can go out without a target: the other messages would carry the
        // "DXCALL" placeholder. TX can be on with no station selected.
        if self.qso.dx_call.is_empty() && self.qso.active_tx != TxSlot::Tx6 {
            return;
        }
        if !(self.qso.tx_enabled
            && !self.tx_in_progress
            && clock.is_even == self.qso.tx_even
            && clock.elapsed_s < TX_START_WINDOW_S
            && self.last_tx_slot_index != Some(clock.slot_index))
        {
            return;
        }
        let id = self.id_due();
        let is_id = id.is_some();
        let msg = id.unwrap_or_else(|| self.qso.current_tx_message().to_string());
        match encode_tx_audio(&msg, self.qso.tx_freq_hz, self.mode, self.tx_gain) {
            Ok(samples) => {
                self.radio.send(RadioCommand::TransmitAudio {
                    samples,
                    sample_rate: ft8_queue_engine::NATIVE_SAMPLE_RATE,
                });
                self.last_tx_slot_index = Some(clock.slot_index);
                self.tx_in_progress = true;
                // An identification is not the sequencer's message: it advances nothing.
                self.tx_is_id = is_id;
                self.tx_sent = (!is_id).then(|| (self.qso.active_tx, self.qso.dx_call.clone(), self.qso.rst_sent));
                self.tx_used = true;
                self.reply_due = None;
                let dx = self.qso.dx_call.clone();
                if !is_id {
                    self.queue.count_call(&dx);
                }
                self.state_dirty = true;
                let at_newest = self.is_at_newest_decode();
                self.decodes.push(DecodeRow {
                    utc_hhmmss: hhmmss(clock.slot_utc_sec),
                    snr_db: 0,
                    dt_s: 0.0,
                    freq_hz: self.qso.tx_freq_hz,
                    message: msg.clone(),
                    kind: DecodeKind::MyTx,
                    is_even: clock.is_even,
                    call: (!is_id && !self.qso.dx_call.is_empty()).then(|| self.qso.dx_call.clone()),
                    grid: None,
                });
                if self.decode_pending.is_some() {
                    self.tx_rows_ahead += 1;
                    self.log_file("decode still running — transmitting without it");
                }
                self.trim_decodes(at_newest, 1);
                let label = if is_id { "ID" } else { self.qso.active_tx.label() };
                self.log(format!("TX {label} @ {:.0} Hz: {msg}", self.qso.tx_freq_hz));
            }
            Err(e) => {
                self.log(format!("TX encode failed for '{msg}': {e}"));
                self.qso.halt_tx();
            }
        }
    }

    fn save_state(&mut self) {
        self.state_dirty = false;
        if let Err(e) = self.queue.save_state(&self.cfg.state_file) {
            self.log(format!("queue state save failed: {e}"));
        }
    }

    // ------------------------------------------------------------ selection

    fn pane_len(&self) -> usize {
        match self.focused {
            Pane::BandActivity => self.decodes.len(),
            Pane::Queue => self.queue_rows().len(),
            Pane::Answering => self.am.len(),
            Pane::RecentCqs => self.queue.sorted_recent_cqs(Instant::now()).len(),
            Pane::TxMessages => 6,
        }
    }

    fn clamp_selections(&mut self) {
        let max = |n: usize| n.saturating_sub(1);
        self.decode_sel = self.decode_sel.min(max(self.decodes.len()));
        self.queue_sel = self.queue_sel.min(max(self.queue_rows().len()));
        self.cq_sel = self.cq_sel.min(max(self.queue.sorted_recent_cqs(Instant::now()).len()));
        self.tx_sel = self.tx_sel.min(5);
        self.am_sel = self.am_sel.min(self.am.len().saturating_sub(1));
    }

    fn move_selection(&mut self, delta: isize) {
        let len = self.pane_len();
        if len == 0 {
            return;
        }
        let sel = match self.focused {
            Pane::BandActivity => &mut self.decode_sel,
            Pane::Queue => &mut self.queue_sel,
            Pane::Answering => &mut self.am_sel,
            Pane::RecentCqs => &mut self.cq_sel,
            Pane::TxMessages => &mut self.tx_sel,
        };
        *sel = (*sel as isize + delta).clamp(0, len as isize - 1) as usize;
    }

    /// Jump to the first (top) or last (bottom) row as displayed in the focused pane.
    fn jump_selection(&mut self, bottom: bool) {
        let len = self.pane_len();
        if len == 0 {
            return;
        }
        let idx = if bottom { len - 1 } else { 0 };
        match self.focused {
            Pane::BandActivity => self.decode_sel = idx,
            Pane::Queue => self.queue_sel = idx,
            Pane::Answering => self.am_sel = idx,
            Pane::RecentCqs => self.cq_sel = idx,
            Pane::TxMessages => self.tx_sel = idx,
        }
        self.status_msg = Some(if bottom { "jumped to bottom" } else { "jumped to top" }.into());
    }

    /// First press arms, second consecutive press clears Band Activity.
    /// Start the panes fresh when the band changes, however it changed (command or radio).
    /// The queue keeps only entries added for the new band; the logbook is untouched.
    fn check_band_change(&mut self) {
        if !self.radio_state.connected {
            self.connected_since = None;
        } else if self.connected_since.is_none() {
            self.connected_since = Some(Instant::now());
        }
        let band = self.cur_band();
        if self.queue.band != band {
            self.queue.band = band.to_string();
        }
        if band == "ANY" {
            if self.radio_state.dial_freq_hz > 0 && (self.tx_in_progress || self.qso.tx_enabled) {
                self.halt_tx_now();
                self.log("outside the amateur bands — TX off".into());
                self.status_msg = Some("out of band: TX off".into());
            }
            return;
        }
        if band == self.last_band {
            return;
        }
        let first = self.last_band == "ANY";
        self.last_band = band;
        if first {
            return;
        }
        self.halt_tx_now();
        self.stop_run();
        self.return_to_cq = false;
        self.qso.clear_dx();
        self.queue.clear_heard();
        // Startup and reconnects move the dial on their own; only a settled radio clears the queue.
        if self.connected_since.is_some_and(|t| t.elapsed() >= BAND_SETTLE) {
            let gone = self.queue.keep_only_band(band);
            if !gone.is_empty() {
                self.log_file(&format!("band change: removed from queue: {}", gone.join(", ")));
                self.log(format!("queue cleared ({} removed)", gone.len()));
                self.state_dirty = true;
            }
        } else {
            self.queue.clear_active();
        }
        self.am.clear();
        self.am_active = None;
        self.pending_73.clear();
        self.awaiting_final = None;
        self.decodes.clear();
        self.dsp.reset_audio();
        self.rec_tx_freq = None;
        self.decode_sel = 0;
        self.queue_sel = 0;
        self.cq_sel = 0;
        self.am_sel = 0;
        if self.focused == Pane::Answering {
            self.focused = Pane::Queue; // any Run has just ended
        }
        self.log(format!("band changed to {band} — panes cleared, TX off"));
        self.status_msg = Some(format!("{band}: panes cleared, TX off (T to enable)"));
    }

    fn clear_activity_confirm(&mut self) {
        if self.clear_armed {
            self.clear_armed = false;
            let n = self.decodes.len();
            self.decodes.clear();
            self.decode_sel = 0;
            self.log(format!("Band Activity cleared ({n} decodes)"));
            self.status_msg = Some(format!("Band Activity cleared ({n})"));
        } else {
            self.clear_armed = true;
            self.status_msg = Some("Press X again to clear Band Activity (any other key cancels)".into());
        }
    }

    /// Queue rows as the pane lists them: everything, or in single-band view only the entries
    /// for the current band and mode (including ANY).
    fn queue_rows(&self) -> Vec<(QueueKey, QueueEntry)> {
        let mut rows = self.queue.flat_entries();
        if self.single_band {
            let (band, mode) = (self.cur_band(), mode_name(self.mode));
            rows.retain(|(k, _)| k.matches(band, mode));
        }
        rows
    }

    fn set_single_band(&mut self, on: bool) -> String {
        let selected = self.selected_queue_call();
        self.single_band = on;
        let rows = self.queue_rows();
        self.queue_sel = selected
            .and_then(|(k, c)| rows.iter().position(|(rk, e)| *rk == k && e.call == c))
            .unwrap_or(0);
        if on {
            "Queue view: SINGLE band (current band/mode only)".into()
        } else {
            "Queue view: MULTI band (all queues)".into()
        }
    }

    fn selected_queue_call(&self) -> Option<(QueueKey, String)> {
        self.queue_rows()
            .get(self.queue_sel)
            .map(|(k, e)| (k.clone(), e.call.clone()))
    }

    // ------------------------------------------------------------- key input

    pub fn handle_key(&mut self, key: KeyEvent) {
        if key.kind == KeyEventKind::Release {
            return;
        }
        self.last_key = Instant::now();
        // The timeout pop-up takes Enter or Esc wherever the operator was; TX stays off.
        let typing = matches!(self.modal, ModalState::Command { .. });
        if !typing && self.idle_alert().is_some() && matches!(key.code, KeyCode::Enter | KeyCode::Esc) {
            self.idle_since = None;
            return;
        }
        if !matches!(key.code, KeyCode::Char('X')) {
            self.clear_armed = false;
            self.am_clear_armed = false;
        }
        match self.modal.clone() {
            ModalState::Help => {
                if matches!(key.code, KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('Q') | KeyCode::Char('?')) {
                    self.modal = ModalState::None;
                } else if matches!(key.code, KeyCode::Enter | KeyCode::Char('i') | KeyCode::Char('I')) {
                    self.modal = ModalState::Manual(ManualView::default());
                }
            }
            // Halting TX must work from anywhere, unless H is being typed into a search.
            ModalState::Manual(view) if view.input.is_none() && key.code == KeyCode::Char('H') => {
                self.handle_char('H');
            }
            ModalState::Manual(view) => {
                self.modal = view.key(key).map_or(ModalState::None, ModalState::Manual);
            }
            ModalState::HeardMe { sel } => self.handle_heard_key(key, sel),
            ModalState::Sort { sel, then_col } => self.handle_sort_key(key, sel, then_col),
            ModalState::AmOrder { sel } => self.handle_am_order_key(key, sel),
            ModalState::Logbook { log_sel, qso_sel, on_logs, prompt } => {
                self.handle_logbook_key(key, log_sel, qso_sel, on_logs, prompt)
            }
            ModalState::Command { input } => self.handle_command_key(key, input),
            ModalState::AddCall { call, note, band, mode, field_idx } => {
                self.handle_add_key(key, call, note, band, mode, field_idx)
            }
            ModalState::Activate(form) => self.handle_activate_key(key, form),
            ModalState::None => self.handle_normal_key(key),
        }
    }

    fn handle_command_key(&mut self, key: KeyEvent, mut input: String) {
        match key.code {
            KeyCode::Esc => self.modal = ModalState::None,
            KeyCode::Enter => {
                self.modal = ModalState::None;
                let res = self.apply_command(&input);
                let shown = match carries_key(&input) {
                    true => "qrz-key ****".to_string(),
                    false => {
                        self.remember_command(&input);
                        input.clone()
                    }
                };
                self.log(format!(":{shown} -> {res}"));
                self.status_msg = Some(res);
            }
            KeyCode::Backspace => {
                input.pop();
                self.modal = ModalState::Command { input };
            }
            KeyCode::Up if self.history_back < self.history.len() => {
                if self.history_back == 0 {
                    self.history_draft = input;
                }
                self.history_back += 1;
                let input = self.history[self.history.len() - self.history_back].clone();
                self.modal = ModalState::Command { input };
            }
            KeyCode::Down if self.history_back > 0 => {
                self.history_back -= 1;
                let input = match self.history_back {
                    0 => std::mem::take(&mut self.history_draft),
                    n => self.history[self.history.len() - n].clone(),
                };
                self.modal = ModalState::Command { input };
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                input.push(c);
                self.modal = ModalState::Command { input };
            }
            _ => {}
        }
    }

    /// Keep a command for Up to bring back; one run again moves to the newest.
    fn remember_command(&mut self, input: &str) {
        let input = input.trim();
        if input.is_empty() {
            return;
        }
        self.history.retain(|c| c != input);
        self.history.push(input.to_string());
        self.trim_history();
    }

    fn trim_history(&mut self) {
        let excess = self.history.len().saturating_sub(self.cfg.cmd_history);
        self.history.drain(..excess);
    }

    fn handle_add_key(
        &mut self,
        key: KeyEvent,
        mut call: String,
        mut note: String,
        mut band: String,
        mut mode: String,
        mut field_idx: usize,
    ) {
        match key.code {
            KeyCode::Esc => {
                self.modal = ModalState::None;
                return;
            }
            KeyCode::Enter => {
                let res = self
                    .queue
                    .add(&call, note.trim(), QueueKey::new(&band, &mode));
                self.state_dirty = true;
                self.log(res.clone());
                self.status_msg = Some(res);
                self.modal = ModalState::None;
                return;
            }
            KeyCode::Tab => field_idx = (field_idx + 1) % 4,
            KeyCode::BackTab => field_idx = (field_idx + 3) % 4,
            KeyCode::Backspace => {
                match field_idx {
                    0 => call.pop(),
                    1 => note.pop(),
                    2 => band.pop(),
                    _ => mode.pop(),
                };
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => match field_idx {
                0 => call.push(c.to_ascii_uppercase()),
                1 => note.push(c),
                2 => band.push(c),
                _ => mode.push(c),
            },
            _ => {}
        }
        self.modal = ModalState::AddCall { call, note, band, mode, field_idx };
    }

    fn handle_normal_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if self.safety_popup_visible() && matches!(key.code, KeyCode::Enter | KeyCode::Esc) {
            // Acknowledge the pop-up; TX stays locked out until T / :safety reset.
            self.safety_alert_dismissed = true;
            if key.code == KeyCode::Enter {
                return;
            }
        }
        if self.blocked_by_collapse(key.code) {
            if key.code == KeyCode::Enter {
                let r = self.toggle_collapsed(self.focused.section());
                self.status_msg = Some(r);
            } else {
                self.status_msg = Some("pane is collapsed (z opens it)".into());
            }
            return;
        }
        match key.code {
            KeyCode::Char('c') if ctrl => self.quit(),
            KeyCode::Tab => {
                self.focused = self.focused.next();
                while !self.pane_shown(self.focused) {
                    self.focused = self.focused.next();
                }
            }
            KeyCode::BackTab => {
                self.focused = self.focused.prev();
                while !self.pane_shown(self.focused) {
                    self.focused = self.focused.prev();
                }
            }
            KeyCode::Down => self.move_selection(1),
            KeyCode::Up => self.move_selection(-1),
            KeyCode::Right => self.arrow_add(true),
            KeyCode::Left => self.arrow_add(false),
            KeyCode::Home => self.jump_selection(false),
            KeyCode::End => self.jump_selection(true),
            KeyCode::Enter => self.on_enter(),
            KeyCode::Delete => self.remove_selected(),
            KeyCode::Esc => {
                self.halt_by_operator();
                self.queue.clear_active();
                self.status_msg = Some("TX halted (T to resume)".into());
            }
            KeyCode::Char(c) if !ctrl => self.handle_char(c),
            _ => {}
        }
    }

    fn handle_char(&mut self, c: char) {
        match c {
            'Q' => self.quit(),
            'j' => self.move_selection(1),
            'k' => self.move_selection(-1),
            'd' => self.on_drop_or_delete(),
            'h' if self.focused == Pane::RecentCqs => {
                self.queue.hide_logged = !self.queue.hide_logged;
                self.cq_sel = 0;
                let msg = format!(
                    "Recent CQs: logged stations {}",
                    if self.queue.hide_logged { "hidden" } else { "shown" }
                );
                self.status_msg = Some(msg);
            }
            '[' | ']' if self.focused == Pane::RecentCqs => {
                let ttl = self.queue.step_cq_ttl(if c == ']' { 1 } else { -1 });
                self.status_msg = Some(format!("Recent CQs retention: {}", fmt_retention(ttl)));
            }
            '0'..='9' if self.focused == Pane::Queue => {
                if let Some(s) = QueueSort::from_digit(c) {
                    self.set_queue_sort(s, None);
                }
            }
            'F' => {
                self.show_helpers = !self.show_helpers;
                self.status_msg = Some(format!(
                    "pane helper footers {}",
                    if self.show_helpers { "shown" } else { "hidden" }
                ));
            }
            'g' => self.jump_selection(false),
            'G' => self.jump_selection(true),
            'X' if self.focused == Pane::BandActivity => self.clear_activity_confirm(),
            'X' if self.focused == Pane::Answering => self.clear_am_confirm(),
            'X' if self.focused == Pane::Queue => self.clear_queue_confirm(),
            'm' if self.focused == Pane::Queue => {
                let n = self.queue.cycle_max_calls();
                let hold = if n > 0 { " (applies in 3s)" } else { "" };
                self.status_msg = Some(format!("Queue: remove after {}{hold}", fmt_max_calls(n)));
            }
            't' if self.focused == Pane::Queue => {
                let s = self.queue.cycle_expire();
                let hold = if s > 0 { " (applies in 3s)" } else { "" };
                self.status_msg = Some(format!("Queue: remove if unheard {}{hold}", fmt_expire(s)));
            }
            'b' if self.focused == Pane::Queue => {
                let r = self.set_single_band(!self.single_band);
                self.status_msg = Some(r);
            }
            '[' | 'K' => self.move_selected_entry(-1),
            ']' | 'J' => self.move_selected_entry(1),
            'x' if matches!(self.focused, Pane::Queue | Pane::Answering) => self.remove_selected(),
            'a' => self.open_add_modal(),
            '+' if self.focused == Pane::RecentCqs => {
                let r = self.add_all_cqs();
                self.status_msg = Some(r);
            }
            'A' => {
                if self.queue.armed {
                    self.queue.armed = false;
                } else {
                    self.arm_queue();
                }
                let s = if self.queue.armed { "ARMED" } else { "DISARMED" };
                self.log(format!("call queue {s}"));
                self.status_msg = Some(format!("queue {s}"));
            }
            'T' | ' ' => {
                if let Some(r) = self.tx_lockout.take() {
                    self.log(format!("SAFETY: lockout cleared (was: {r})"));
                }
                if self.qso.tx_enabled && !self.operator_halt {
                    self.halt_by_operator();
                } else {
                    self.resume_tx();
                    self.qso.tx_enabled = true;
                }
                let s = if !self.qso.tx_enabled {
                    "TX disabled"
                } else if self.qso.dx_call.is_empty() && self.qso.active_tx != TxSlot::Tx6 {
                    "TX enabled — no station selected"
                } else {
                    "TX enabled"
                };
                self.status_msg = Some(s.into());
            }
            'H' => {
                self.stop_run();
                self.halt_by_operator();
                self.queue.clear_active();
                self.queue.armed = false;
                self.log("HALT: TX stopped, queue disarmed".into());
                self.status_msg = Some("HALT — queue disarmed".into());
            }
            'C' if self.run.is_some() => {
                let r = self.start_run(None);
                self.status_msg = Some(r);
            }
            'C' => {
                self.resume_tx();
                self.return_to_cq = true;
                self.queue.clear_active();
                self.qso.tx_even = !self.cfg.cq_odd;
                self.qso.start_cq(None);
                self.status_msg = Some("calling CQ".into());
            }
            'S' => self.skip_current(),
            's' => {
                let sel = QueueSort::ALL.iter().position(|s| *s == self.queue.sort).unwrap_or(0);
                self.modal = ModalState::Sort { sel, then_col: false };
            }
            'z' => {
                let r = self.toggle_collapsed(self.focused.section());
                self.status_msg = Some(r);
            }
            'Z' => {
                self.collapsed = Collapsed::default();
                self.status_msg = Some("all panes open".into());
            }
            'O' => {
                let r = self.toggle_run();
                self.status_msg = Some(r);
            }
            'E' => {
                self.qso.tx_even = !self.qso.tx_even;
                if let Some(r) = &mut self.run {
                    r.tx_even = self.qso.tx_even;
                }
                self.status_msg = Some(format!("TX {} slots", if self.qso.tx_even { "even" } else { "odd" }));
            }
            'B' => self.modal = ModalState::HeardMe { sel: 0 },
            'L' => self.open_logbook(),
            'U' => {
                let r = self.set_units(self.cfg.units.other());
                self.status_msg = Some(r);
            }
            'o' if self.focused == Pane::Answering => {
                let sel = AmOrder::ALL.iter().position(|o| *o == self.am.order).unwrap_or(0);
                self.modal = ModalState::AmOrder { sel };
            }
            'm' if self.focused == Pane::Answering => {
                let next = match self.am.max {
                    0 => 12,
                    n if n < 25 => 25,
                    n if n < 50 => 50,
                    n if n < 100 => 100,
                    _ => 0,
                };
                let r = self.set_am_max(next);
                self.status_msg = Some(r);
            }
            'W' => {
                let r = self.toggle_am();
                self.status_msg = Some(r);
            }
            'P' => {
                self.set_hunt(!self.queue.hunt);
                self.status_msg = Some(self.queue_mode_msg());
            }
            'V' => {
                self.view_mode = self.view_mode.next();
                self.status_msg = Some(format!("view: {}", self.view_mode.label()));
            }
            'f' if self.run.is_some() => {
                self.status_msg = Some("TX freq is held while Run is on".into());
            }
            'f' => {
                self.qso.hold_tx_freq = !self.qso.hold_tx_freq;
                self.status_msg = Some(format!("hold TX freq {}", if self.qso.hold_tx_freq { "ON" } else { "OFF" }));
            }
            'M' => {
                let m = match self.mode {
                    Mode::Ft8 => Mode::Ft4,
                    Mode::Ft4 => Mode::Ft8,
                };
                self.set_mode(m);
            }
            '<' => self.adjust_tx_freq(-FREQ_STEP_HZ),
            '>' => self.adjust_tx_freq(FREQ_STEP_HZ),
            'r' | 'R' => {
                let msg = self.apply_recommended_tx_freq();
                self.status_msg = Some(msg);
            }
            'n' | 'N' => {
                let next = match self.qso.max_step_attempts {
                    0 => 1,
                    1 => 2,
                    2 => 3,
                    3 => 4,
                    4 => 5,
                    _ => 0,
                };
                self.qso.max_step_attempts = next;
                self.queue.tx_turn_limit = next;
                let msg = if next == 0 {
                    "TX turns/step: OFF (unlimited)".to_string()
                } else {
                    format!("TX turns/step: {next}")
                };
                self.log(msg.clone());
                self.status_msg = Some(msg);
            }
            '-' | '_' => self.adjust_radio_power(-i16::from(self.cfg.power_step)),
            '+' | '=' => self.adjust_radio_power(i16::from(self.cfg.power_step)),
            ':' => {
                self.history_back = 0;
                self.modal = ModalState::Command { input: String::new() };
            }
            '?' => self.modal = ModalState::Help,
            'i' | 'I' => self.modal = ModalState::Manual(ManualView::default()),
            _ => {}
        }
    }

    /// Keys inside the answering machine order pop-up.
    fn handle_am_order_key(&mut self, key: KeyEvent, sel: usize) {
        let count = AmOrder::ALL.len();
        let sel = sel.min(count - 1);
        let (next, picked) = match key.code {
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('o') => (None, None),
            KeyCode::Down | KeyCode::Char('j') => (Some((sel + 1) % count), None),
            KeyCode::Up | KeyCode::Char('k') => (Some((sel + count - 1) % count), None),
            KeyCode::Enter => (None, Some(AmOrder::ALL[sel])),
            KeyCode::Char(c @ '1'..='9') => match AmOrder::ALL.get(c as usize - '1' as usize) {
                Some(o) => (None, Some(*o)),
                None => (Some(sel), None),
            },
            _ => (Some(sel), None),
        };
        self.modal = next.map_or(ModalState::None, |sel| ModalState::AmOrder { sel });
        if let Some(order) = picked {
            let r = self.set_am_order(order);
            self.status_msg = Some(r);
        }
    }

    /// Keys inside the queue sort pop-up.
    fn handle_sort_key(&mut self, key: KeyEvent, sel: usize, then_col: bool) {
        let last = QueueSort::ALL.len() - 1;
        let mut new_sel = sel.min(last);
        let picked = match key.code {
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('s') => {
                self.modal = ModalState::None;
                return;
            }
            KeyCode::Down | KeyCode::Char('j') => {
                new_sel = (new_sel + 1) % (last + 1);
                None
            }
            KeyCode::Up | KeyCode::Char('k') => {
                new_sel = new_sel.checked_sub(1).unwrap_or(last);
                None
            }
            KeyCode::Home | KeyCode::Char('g') => {
                new_sel = 0;
                None
            }
            KeyCode::End | KeyCode::Char('G') => {
                new_sel = last;
                None
            }
            KeyCode::Enter => Some(QueueSort::ALL[new_sel]),
            KeyCode::Tab | KeyCode::BackTab => {
                let row = |s: QueueSort| QueueSort::ALL.iter().position(|x| *x == s).unwrap_or(0);
                if then_col {
                    self.modal = ModalState::Sort { sel: row(self.queue.sort), then_col: false };
                    return;
                }
                // Leaving the first column takes the highlighted row as the first sort.
                let first = QueueSort::ALL[new_sel];
                if first != self.queue.sort {
                    self.set_queue_sort(first, self.queue.then);
                }
                if first == QueueSort::Manual {
                    self.status_msg = Some("Manual takes no second sort".into());
                    self.modal = ModalState::Sort { sel: new_sel, then_col: false };
                } else {
                    let sel = self.queue.then.map_or(new_sel, row);
                    self.modal = ModalState::Sort { sel, then_col: true };
                }
                return;
            }
            KeyCode::Char('x') => {
                if self.queue.then.is_some() {
                    self.set_queue_sort(self.queue.sort, None);
                }
                None
            }
            KeyCode::Char(c) => QueueSort::from_key(c),
            _ => None,
        };
        match picked {
            Some(s) => {
                self.modal = ModalState::None;
                if then_col {
                    self.set_queue_sort(self.queue.sort, Some(s));
                } else {
                    self.set_queue_sort(s, None);
                }
            }
            None => self.modal = ModalState::Sort { sel: new_sel, then_col },
        }
    }

    fn set_queue_sort(&mut self, sort: QueueSort, then: Option<QueueSort>) {
        self.queue.set_sort(sort, then);
        self.queue_sel = 0;
        self.clear_armed = false;
        let msg = format!("Queue sort: {}", self.queue.sort_label());
        self.log(msg.clone());
        self.status_msg = Some(msg);
    }

    /// First press arms, second consecutive press clears the answering machine.
    fn clear_am_confirm(&mut self) {
        if self.am_clear_armed {
            self.am_clear_armed = false;
            let n = self.am.clear();
            self.am_sel = 0;
            self.log(format!("AM: cleared {n} caller(s)"));
            self.status_msg = Some(format!("answering machine cleared ({n})"));
        } else {
            self.am_clear_armed = true;
            self.status_msg = Some("Press X again to clear the answering machine (any other key cancels)".into());
        }
    }

    /// First press arms, second consecutive press clears the whole queue.
    fn clear_queue_confirm(&mut self) {
        if self.clear_armed {
            self.clear_armed = false;
            self.state_dirty = true;
            self.queue_sel = 0;
            // Single-band view never deletes entries you can't see.
            let msg = if self.single_band {
                let rows = self.queue_rows();
                for (k, e) in &rows {
                    self.queue.remove(&e.call, Some(k.clone()));
                }
                format!("cleared {} on this band", rows.len())
            } else {
                self.queue.clear(None)
            };
            self.log(format!("Queue: {msg}"));
            self.status_msg = Some(format!("Queue {msg}"));
        } else {
            self.clear_armed = true;
            let what = if self.single_band { "this band's queue" } else { "the entire call queue" };
            self.status_msg = Some(format!("Press X again to clear {what} (any other key cancels)"));
        }
    }

    fn quit(&mut self) {
        self.halt_tx_now();
        self.should_quit = true;
    }

    fn adjust_tx_freq(&mut self, delta: f32) {
        self.qso.tx_freq_hz = (self.qso.tx_freq_hz + delta).clamp(200.0, 2800.0);
        self.status_msg = Some(format!("TX freq {:.0} Hz", self.qso.tx_freq_hz));
    }

    /// Latest per-slot clear-frequency recommendation.
    pub fn recommended_tx_freq_hz(&self) -> Option<f32> {
        self.rec_tx_freq
    }

    fn compute_recommended_tx_freq(&self) -> Option<f32> {
        let signals: Vec<SignalActivity> = self
            .decodes
            .iter()
            .rev()
            .filter(|r| r.kind != DecodeKind::MyTx)
            .take(60)
            .map(|r| SignalActivity {
                freq_hz: r.freq_hz,
                snr_db: r.snr_db,
                same_tx_parity: r.is_even == self.qso.tx_even,
            })
            .collect();
        recommend_clear_tx_freq(self.mode, &signals, &self.dsp.waterfall)
    }

    pub fn apply_recommended_tx_freq(&mut self) -> String {
        if self.rec_tx_freq.is_none() {
            self.rec_tx_freq = self.compute_recommended_tx_freq();
        }
        match self.recommended_tx_freq_hz() {
            Some(f) => {
                self.qso.tx_freq_hz = f;
                let msg = format!("TX freq -> {f:.0} Hz (recommended clear spot)");
                self.log(msg.clone());
                msg
            }
            None => "no band activity yet to recommend a clear TX freq".into(),
        }
    }

    fn set_radio_power(&mut self, pct: u8) {
        let p = pct.min(100);
        self.power_set_at = Some(Instant::now());
        self.radio_state.tx_drive_pct = Some(p);
        self.radio.send(RadioCommand::SetDrive(p));
        let msg = format!("radio power {p}%");
        self.log(msg.clone());
        self.status_msg = Some(msg);
    }

    fn adjust_radio_power(&mut self, delta: i16) {
        if delta > 0 && self.cfg.max_tx_watts > 0.0 {
            if let Some(w) = self.radio_state.tx_power_w.filter(|w| *w >= self.cfg.max_tx_watts) {
                self.status_msg = Some(format!(
                    "Not raising drive: last output {w:.1}W is at the {:.1}W limit",
                    self.cfg.max_tx_watts
                ));
                return;
            }
        }
        let cur = self.radio_state.tx_drive_pct.unwrap_or(25) as i16;
        let next = (cur + delta).clamp(0, 100) as u8;
        self.set_radio_power(next);
    }

    fn set_mode(&mut self, m: Mode) {
        self.mode = m;
        self.rec_tx_freq = None;
        self.dsp.set_mode(m);
        self.qso.rebuild_messages();
        let band = self.cur_band();
        if let Some(f) = band_dial_freq(band, m) {
            self.command_freq(f);
        }
        self.log(format!("mode -> {}", mode_name(m)));
        self.status_msg = Some(format!("mode {}", mode_name(m)));
    }

    fn skip_current(&mut self) {
        match self.queue.skip_active() {
            Some(c) => {
                self.log(format!("SKIP {c}"));
                self.status_msg = Some(format!("skipped {c}"));
            }
            None => self.status_msg = Some("no active queued station".into()),
        }
        self.halt_tx_now();
        self.qso.clear_dx();
        self.resume_operating_state();
    }

    /// An interval CQ is owed: enough contacts or time have passed without one.
    fn cq_due(&self) -> bool {
        let Some(r) = &self.run else { return false };
        let (qsos, min) = (self.cfg.cq_every_qsos, self.cfg.cq_every_min);
        (qsos > 0 && r.since_cq_qsos >= qsos)
            || (min > 0 && r.last_cq.elapsed() >= Duration::from_secs(min.saturating_mul(60)))
    }

    /// The answering machine waits while an interval CQ goes out and is answered.
    fn cq_break(&self) -> bool {
        !self.am.disabled && (self.cq_due() || self.run.as_ref().is_some_and(|r| r.cq_listen))
    }

    fn note_cq_sent(&mut self) {
        let due = self.cq_due();
        if let Some(r) = &mut self.run {
            r.since_cq_qsos = 0;
            r.last_cq = Instant::now();
            r.cq_listen = due;
        }
        if due {
            self.log("RUN: interval CQ sent".into());
        }
    }

    /// Run mode: go back to CQ as soon as nothing is left to send to anyone.
    fn run_next_cq(&mut self) {
        let Some(tx_even) = self.run.as_ref().map(|r| r.tx_even) else { return };
        let calling = self.qso.tx_enabled
            && (self.qso.stage == QsoStage::CallingCq || !self.qso.dx_call.is_empty());
        if calling || self.tx_in_progress || self.holding_for_final() {
            return;
        }
        self.queue.clear_active();
        self.qso.tx_even = tx_even;
        self.qso.start_cq(run_directive(&self.cfg.run_directive));
    }

    /// Start a Run: CQ, work each answer and the answering machine, then CQ again.
    /// The queue is left alone and the TX frequency is held.
    fn start_run(&mut self, directive: Option<&str>) -> String {
        if let Some(r) = &self.tx_lockout {
            return format!("Run not started — TX locked out: {r} (:safety reset)");
        }
        if let Some(d) = directive {
            let d = d.to_ascii_uppercase();
            let letters = (1..=4).contains(&d.len()) && d.chars().all(|c| c.is_ascii_uppercase());
            let khz = d.len() == 3 && d.chars().all(|c| c.is_ascii_digit());
            if d != "NONE" && !letters && !khz {
                return "usage: run [on|off] [DIRECTIVE: 1-4 letters, or none]".into();
            }
            self.cfg.run_directive = d;
        }
        if self.run.is_none() {
            self.run = Some(RunState { tx_even: !self.cfg.cq_odd, previous_hold: self.qso.hold_tx_freq, started: Instant::now(),
                since_cq_qsos: 0,
                last_cq: Instant::now(),
                cq_listen: false,
            });
            if let Some(f) = self.cfg.run_freq.filter(|f| (200.0..=2800.0).contains(f)) {
                self.qso.tx_freq_hz = f;
            }
            self.qso.hold_tx_freq = true;
            // Drop a call of ours that nobody has answered; a QSO under way finishes first.
            if self.qso.stage == QsoStage::Calling {
                self.halt_tx_now();
                self.qso.clear_dx();
            }
            self.queue.clear_active();
            // A contact under way keeps its slot; the Run takes its own at the next CQ.
            if !self.contact_under_way() {
                self.qso.tx_even = !self.cfg.cq_odd;
            }
            if !self.pane_shown(self.focused) {
                self.focused = Pane::Answering;
            }
        }
        self.cfg.run_freq = Some(self.qso.tx_freq_hz);
        self.last_key = Instant::now();
        self.return_to_cq = false;
        self.resume_tx();
        // A new directive replaces the CQ already being called.
        if self.qso.stage == QsoStage::CallingCq {
            self.qso.tx_enabled = false;
        }
        self.try_queue_pick();
        let cq = run_directive(&self.cfg.run_directive).map_or_else(|| "CQ".to_string(), |d| format!("CQ {d}"));
        let am = if self.am.disabled { " — answering machine is OFF (W)" } else { "" };
        let msg = format!("RUN on: {cq} @ {:.0} Hz held{am}", self.qso.tx_freq_hz);
        self.log(msg.clone());
        msg
    }

    /// End a Run. A QSO under way carries on; a CQ is stopped.
    fn stop_run(&mut self) {
        let Some(run) = self.run.take() else { return };
        self.cfg.run_freq = Some(self.qso.tx_freq_hz);
        self.qso.hold_tx_freq = run.previous_hold;
        if !self.pane_shown(self.focused) {
            self.focused = Pane::Queue;
        }
        if self.qso.stage == QsoStage::CallingCq {
            self.halt_tx_now();
            self.qso.clear_dx();
        }
        self.log("RUN off".into());
    }

    /// Keep the callers in answering order, with the cursor on the same one.
    fn sort_am(&mut self) {
        let selected = (self.am_sel > 0).then(|| self.am.entries.get(self.am_sel).map(|e| e.call.clone())).flatten();
        self.am.sort(Instant::now());
        if let Some(i) = selected.and_then(|c| self.am.entries.iter().position(|e| e.call == c)) {
            self.am_sel = i;
        }
    }

    fn set_am_order(&mut self, order: AmOrder) -> String {
        self.am.order = order;
        self.cfg.am_order = order.name().into();
        self.sort_am();
        format!("answering machine answers {} first", order.name())
    }

    fn set_am_max(&mut self, max: usize) -> String {
        self.am.set_max(max);
        self.cfg.am_max = max;
        self.am_sel = self.am_sel.min(self.am.len().saturating_sub(1));
        format!("answering machine holds {}", fmt_am_max(max))
    }

    /// Run mode stops transmitting when nobody has touched a key for a while. A contact
    /// already under way is finished, or dropped by the TX turn limit, first.
    fn check_run_watchdog(&mut self) {
        let limit = self.cfg.run_timeout;
        let timed_out = self.run.is_some()
            && limit > 0
            && !self.operator_halt
            && self.last_key.elapsed() >= Duration::from_secs(limit.saturating_mul(60));
        if !timed_out {
            // A key press (or the Run ending) calls the stop off.
            self.end_wind_down();
            return;
        }
        if let Some((since, _)) = self.winding_down {
            if !self.contact_under_way() || since.elapsed() >= WIND_DOWN_MAX {
                self.stop_for_timeout();
            }
            return;
        }
        // Unlimited turns: each step gets one send, and one already repeated stops here.
        let turns = self.qso.max_step_attempts;
        let repeated = turns == 0 && self.qso.step_attempts > 1;
        if repeated || !self.contact_under_way() {
            self.stop_for_timeout();
            return;
        }
        self.winding_down = Some((Instant::now(), turns));
        if turns == 0 {
            self.qso.max_step_attempts = 1;
        }
        let msg = format!("RUN timed out: finishing {}, then TX off", self.qso.dx_call);
        self.log(msg.clone());
        self.status_msg = Some(msg);
    }

    /// A contact we are still sending, or still expecting an answer, for.
    fn contact_under_way(&self) -> bool {
        if self.tx_lockout.is_some() || self.qso.dx_call.is_empty() {
            return false;
        }
        if self.tx_in_progress || self.holding_for_final() {
            return true;
        }
        match self.qso.stage {
            // Out of turns with no reply slot left to wait for: nothing more will happen.
            QsoStage::Calling | QsoStage::ReportSent | QsoStage::RReportSent | QsoStage::Rr73Sent => {
                self.qso.tx_enabled && (!self.qso.attempts_exhausted() || self.reply_due.is_some())
            }
            QsoStage::Completed => self.qso.tx_enabled,
            QsoStage::Idle | QsoStage::CallingCq => false,
        }
    }

    fn end_wind_down(&mut self) {
        if let Some((_, turns)) = self.winding_down.take() {
            self.qso.max_step_attempts = turns;
        }
    }

    fn stop_for_timeout(&mut self) {
        self.halt_by_operator();
        self.idle_since = Some(self.last_key);
        let msg = format!("RUN paused: no key press for {} min (T resumes)", self.cfg.run_timeout);
        self.log(msg.clone());
        self.status_msg = Some(msg);
        let _ = std::io::stdout().write_all(b"\x07");
        let _ = std::io::stdout().flush();
    }

    /// The Run status line: park, contacts today, rate, callers waiting, watchdog.
    fn run_status(&self) -> String {
        let Some(run) = &self.run else { return String::new() };
        let today = chrono::Utc::now().format("%Y-%m-%d").to_string();
        let n = self.log_days.iter().filter(|d| **d == today).count();
        let count = if let Some(park) = crate::logbook::activation_ref(&self.cfg.adif) {
            format!("{park} {n}/10")
        } else if let Some(event) = crate::logbook::activation_event(&self.cfg.adif) {
            format!("{} {} QSOs", event.name, self.log_days.len())
        } else {
            format!("{n} today")
        };
        // Over the Run or the last hour, but never less than 10 minutes.
        let window = run.started.elapsed().clamp(Duration::from_secs(600), Duration::from_secs(3600));
        let recent = self
            .contact_times
            .iter()
            .filter(|t| **t >= run.started && t.elapsed() <= window)
            .count();
        let rate = recent as u64 * 3600 / window.as_secs();
        let stop = match self.cfg.run_timeout {
            _ if self.operator_halt => "  PAUSED".to_string(),
            _ if self.winding_down.is_some() => "  STOPPING".to_string(),
            0 => String::new(),
            m => {
                let left = (m.saturating_mul(60)).saturating_sub(self.last_key.elapsed().as_secs());
                format!("  stop {}:{:02}", left / 60, left % 60)
            }
        };
        let mut next = Vec::new();
        if self.cfg.cq_every_qsos > 0 {
            next.push(format!("{}q", self.cfg.cq_every_qsos.saturating_sub(run.since_cq_qsos)));
        }
        if self.cfg.cq_every_min > 0 {
            let left = self.cfg.cq_every_min.saturating_mul(60).saturating_sub(run.last_cq.elapsed().as_secs());
            next.push(format!("{}:{:02}", left / 60, left % 60));
        }
        let cq = match next.is_empty() || self.winding_down.is_some() {
            true => String::new(),
            false if self.cq_due() => "  CQ next".into(),
            false => format!("  CQ {}", next.join("/")),
        };
        format!("{count}  {rate}/h  wait {}{cq}{stop}", self.am.len())
    }

    fn set_grid(&mut self, grid: &str) {
        self.cfg.grid = grid.to_ascii_uppercase();
        let grid = self.cfg.normalized_grid();
        self.qso.my_grid = grid.clone();
        self.qso.rebuild_messages();
        self.am.my_grid = grid.clone();
        self.psk.set_station(self.cfg.normalized_call(), grid);
    }

    fn activation_name(&self) -> Option<(bool, String)> {
        crate::logbook::activation_ref(&self.cfg.adif)
            .map(|p| (false, p))
            .or_else(|| crate::logbook::activation_event(&self.cfg.adif).map(|e| (true, e.name)))
    }

    fn open_activate(&mut self) {
        let running = self.activation_name();
        let event = running.as_ref().is_some_and(|r| r.0);
        let call = self.cfg.normalized_call();
        let past = if running.is_some() { Vec::new() } else { self.past_activations() };
        self.modal = ModalState::Activate(ActivateForm {
            picking: !past.is_empty(),
            past,
            event,
            call: if event && call != self.cfg.home_call() { call } else { String::new() },
            grid: self.cfg.normalized_grid(),
            state: self.cfg.my_state.clone(),
            county: self.cfg.my_cnty.split_once(',').map_or(self.cfg.my_cnty.as_str(), |c| c.1).to_string(),
            rig: self.cfg.my_rig.clone(),
            antenna: self.cfg.my_antenna.clone(),
            field: if running.is_some() { if event { 3 } else { 2 } } else { 1 },
            running: running.is_some(),
            name: running.map(|r| r.1).unwrap_or_default(),
            ..ActivateForm::default()
        });
    }

    fn past_activations(&self) -> Vec<PastActivation> {
        let home = self.cfg.home_call();
        crate::logbook::activations(&self.cfg.adif)
            .into_iter()
            .map(|path| {
                let park = crate::logbook::activation_ref(&path);
                let found = crate::logbook::activation_event(&path);
                let event = park.is_none();
                let call = found.as_ref().and_then(|e| e.call.clone()).filter(|c| *c != home).unwrap_or_default();
                let name = park.or_else(|| found.map(|e| e.name)).unwrap_or_default();
                let records = std::fs::read_to_string(&path).map(|t| crate::adif::parse_adif_records(&t)).unwrap_or_default();
                // What the last contact recorded, else what we have now.
                let last = |tag: &str, now: &str| {
                    records.last().and_then(|r| r.get(tag)).filter(|v| !v.is_empty()).cloned().unwrap_or_else(|| now.to_string())
                };
                let county = last("MY_CNTY", &self.cfg.my_cnty);
                let day = crate::logbook::activation_day(&path).unwrap_or_default();
                let short = day.get(5..).unwrap_or_default();
                let on_air = if call.is_empty() { String::new() } else { format!(" {call}") };
                PastActivation {
                    label: format!("{short} {name}{on_air} ({} QSOs)", records.len()),
                    event,
                    grid: last("MY_GRIDSQUARE", &self.cfg.normalized_grid()),
                    state: last("MY_STATE", &self.cfg.my_state),
                    county: county.split_once(',').map_or(county.as_str(), |c| c.1).to_string(),
                    rig: last("MY_RIG", &self.cfg.my_rig),
                    antenna: last("MY_ANTENNA", &self.cfg.my_antenna),
                    name,
                    call,
                    path,
                }
            })
            .collect()
    }

    /// Carry on logging to an earlier activation.
    fn resume_activation(&mut self, target: &std::path::Path) -> Result<(), String> {
        if self.is_busy() {
            return Err("finish or drop the QSO first".into());
        }
        if self.activation_name().is_some() {
            return Err("end the current activation first (:act off)".into());
        }
        let event = crate::logbook::activation_ref(target).is_none();
        let home = std::path::absolute(&self.cfg.adif).unwrap_or_else(|_| self.cfg.adif.clone());
        let (archived, new) = crate::logbook::resume(&home, target)?;
        self.cfg.home_archive = archived;
        self.cfg.home_log = Some(home);
        self.cfg.home_grid = Some(self.cfg.normalized_grid());
        let directive = if event { "none" } else { "POTA" };
        self.prior_directive = Some(std::mem::replace(&mut self.cfg.run_directive, directive.into()));
        let warning = self.switch_log(new);
        if !warning.is_empty() {
            self.log(format!("activation log{warning}"));
        }
        Ok(())
    }

    fn handle_activate_key(&mut self, key: KeyEvent, mut form: ActivateForm) {
        if form.picking {
            let total = form.past.len() + 1;
            match key.code {
                KeyCode::Esc => {
                    self.modal = ModalState::None;
                    return;
                }
                KeyCode::Down | KeyCode::Tab | KeyCode::Char('j') => form.pick = (form.pick + 1) % total,
                KeyCode::Up | KeyCode::BackTab | KeyCode::Char('k') => form.pick = (form.pick + total - 1) % total,
                KeyCode::Enter => {
                    form.picking = false;
                    if let Some(p) = form.pick.checked_sub(1).and_then(|i| form.past.get(i)).cloned() {
                        form.event = p.event;
                        form.name = p.name;
                        form.call = p.call;
                        form.grid = p.grid;
                        form.state = p.state;
                        form.county = p.county;
                        form.rig = p.rig;
                        form.antenna = p.antenna;
                        form.resume = Some(p.path);
                        form.field = if form.event { 3 } else { 2 };
                    }
                }
                _ => {}
            }
            self.modal = ModalState::Activate(form);
            return;
        }
        let rows = form.rows().len();
        match key.code {
            KeyCode::Esc => {
                self.modal = ModalState::None;
                return;
            }
            KeyCode::Enter => match self.submit_activate(&form) {
                Ok(message) => {
                    self.modal = ModalState::None;
                    self.log(message.clone());
                    self.status_msg = Some(message);
                    return;
                }
                Err(e) => form.error = e,
            },
            KeyCode::Tab | KeyCode::Down => form.field = (form.field + 1) % rows,
            KeyCode::BackTab | KeyCode::Up => form.field = (form.field + rows - 1) % rows,
            KeyCode::Char(' ') | KeyCode::Left | KeyCode::Right if form.field == 0 && !form.locked(0) => {
                form.event = !form.event;
                form.name.clear();
            }
            KeyCode::Backspace if !form.locked(form.field) => {
                if let Some(text) = form.selected_mut() {
                    text.pop();
                }
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) && !form.locked(form.field) => {
                form.error.clear();
                if let Some(text) = form.selected_mut().filter(|t| t.len() < 40 && c.is_ascii() && c != '<') {
                    text.push(c);
                }
            }
            _ => {}
        }
        self.modal = ModalState::Activate(form);
    }

    /// Check the form, start the activation if none is running, and keep the details.
    fn submit_activate(&mut self, form: &ActivateForm) -> Result<String, String> {
        let grid = form.grid.trim().to_ascii_uppercase();
        if crate::queue::grid_to_latlon(&grid).is_none() {
            return Err("Grid must be like EM28".into());
        }
        let state = form.state.trim().to_ascii_uppercase();
        if !(state.is_empty() || (state.len() == 2 && state.chars().all(|c| c.is_ascii_alphabetic()))) {
            return Err("State is two letters, like KS".into());
        }
        // ADIF writes a county as `ST,Name`.
        let county = match form.county.trim() {
            "" => String::new(),
            c if c.contains(',') || state.is_empty() => c.to_string(),
            c => format!("{state},{c}"),
        };
        let message = if form.running {
            "activation details saved".to_string()
        } else if let Some(target) = &form.resume {
            self.resume_activation(target)?;
            format!("continuing {} as {} from {grid}", form.name, self.cfg.normalized_call())
        } else {
            let name = form.name.trim().to_string();
            let call = form.call.trim().to_string();
            let mut args: Vec<&str> = if form.event { vec!["event", &name] } else { vec![&name] };
            if form.event && !call.is_empty() {
                args.push(&call);
            }
            if name.is_empty() {
                return Err(if form.event { "Name the event" } else { "Enter the park, like US-1234" }.into());
            }
            let reply = self.activate(&args);
            if !reply.starts_with("activating ") || self.activation_name().is_none() {
                return Err(reply);
            }
            format!("activating {} as {} from {}", name.to_ascii_uppercase(), self.cfg.normalized_call(), grid)
        };
        self.set_grid(&grid);
        self.cfg.my_state = state;
        self.cfg.my_cnty = county;
        self.cfg.my_rig = form.rig.trim().to_string();
        self.cfg.my_antenna = form.antenna.trim().to_string();
        match self.save_activation_details() {
            Ok(()) => Ok(message),
            Err(e) => Ok(format!("{message} — could not save the details to the config: {e}")),
        }
    }

    /// Keep the form's values for a restart, leaving other unsaved settings alone.
    fn save_activation_details(&mut self) -> std::io::Result<()> {
        let Some(config) = self.cfg.config.clone().filter(|_| !self.keep_config_on_exit) else {
            return Ok(());
        };
        match UserSettings::load(&config) {
            Ok(mut s) => {
                s.grid = self.cfg.normalized_grid();
                s.home_grid = self.cfg.home_grid.clone();
                s.my_state = self.cfg.my_state.clone();
                s.my_cnty = self.cfg.my_cnty.clone();
                s.my_rig = self.cfg.my_rig.clone();
                s.my_antenna = self.cfg.my_antenna.clone();
                s.save(&config)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => self.save_user_settings().map(|_| ()),
            Err(e) => Err(e),
        }
    }

    /// `:activate <PARK>` or `:activate event <NAME> [CALL]`: a new log for the
    /// activation. `:activate off`: back to the home log.
    fn activate(&mut self, args: &[&str]) -> String {
        const USAGE: &str = "usage: activate <PARK like US-1234 | event NAME [CALL] | off>";
        let current = crate::logbook::activation_ref(&self.cfg.adif)
            .or_else(|| crate::logbook::activation_event(&self.cfg.adif).map(|e| e.name));
        let Some(first) = args.first() else {
            return current.map_or_else(|| USAGE.into(), |c| format!("activating {c}"));
        };
        if self.is_busy() {
            return "finish or drop the QSO first".into();
        }
        if first.eq_ignore_ascii_case("off") {
            if current.is_none() {
                return "no activation running".into();
            }
            let Some(home) = self.cfg.home_log.clone() else {
                return "home log unknown — pick a log on the logbook screen (L)".into();
            };
            // An empty home log was never archived: there is nothing to restore.
            if let Some(previous) = self.cfg.home_archive.clone() {
                if let Err(e) = crate::logbook::restore(&self.cfg.adif, &previous, &home) {
                    return format!("failed: {e}");
                }
            }
            self.cfg.home_log = None;
            self.cfg.home_archive = None;
            if let Some(d) = self.prior_directive.take() {
                self.cfg.run_directive = d;
            }
            let warning = self.switch_log(home);
            return format!("activation ended; back to the home log, on the air as {}{warning}", self.cfg.normalized_call());
        }
        // (file name part, Run directive, what to call it)
        let (suffix, directive, label) = if first.eq_ignore_ascii_case("event") {
            let Some(name) = args.get(1).and_then(|a| crate::logbook::event_name(a)) else {
                return "usage: activate event <NAME: letters and digits> [CALL]".into();
            };
            let call = match args.get(2) {
                None => None,
                Some(c) => match crate::logbook::event_call(c) {
                    Some(c) => Some(c).filter(|c| *c != self.cfg.home_call()),
                    None => return format!("FT8 cannot send {} as a callsign; use one like W1A, K0ABC or W1AW/0", c.to_ascii_uppercase()),
                },
            };
            // The hourly identification has to go out as written.
            if call.as_deref().is_some_and(crate::logbook::is_one_by_one)
                && crate::logbook::standard_call(&self.cfg.home_call()).is_none()
            {
                return format!("FT8 cannot send {} for the hourly identification", self.cfg.home_call());
            }
            match call {
                Some(c) => (format!("event-{name}-as-{}", c.replace('/', "_")), "none", name),
                None => (format!("event-{name}"), "none", name),
            }
        } else {
            let Some(park) = crate::logbook::park_ref(first) else { return USAGE.into() };
            (format!("pota-{park}"), "POTA", park)
        };
        if current.as_deref() == Some(label.as_str()) {
            return format!("already activating {label}");
        }
        if current.is_some() {
            return "end the current activation first (:activate off)".into();
        }
        let day = chrono::Utc::now().format("%Y%m%d");
        let mut name = format!("{day}-{suffix}");
        let dir = self.cfg.adif.parent().map(std::path::Path::to_path_buf).unwrap_or_default();
        let mut n = 2;
        while dir.join(format!("{name}.adi")).exists() {
            name = format!("{day}-{suffix}-{n}");
            n += 1;
        }
        let home = std::path::absolute(&self.cfg.adif).unwrap_or_else(|_| self.cfg.adif.clone());
        let has_qsos = crate::logbook::read_qsos(&home).is_ok_and(|q| !q.is_empty());
        // A log with contacts moves to the archive; an empty one just stays put.
        let made = if has_qsos {
            crate::logbook::rotate(&home, &name).map(|(archived, new)| (Some(archived), new))
        } else {
            crate::logbook::create_beside(&home, &name).map(|new| (None, new))
        };
        let (archived, new) = match made {
            Ok(m) => m,
            Err(e) => return format!("failed: {e}"),
        };
        self.cfg.home_archive = archived;
        self.cfg.home_log = Some(home);
        self.cfg.home_grid = Some(self.cfg.normalized_grid());
        self.prior_directive = Some(std::mem::replace(&mut self.cfg.run_directive, directive.into()));
        let warning = self.switch_log(new);
        format!(
            "activating {label} as {} from {} — :act sets grid, state and rig{warning}",
            self.cfg.normalized_call(),
            self.cfg.normalized_grid()
        )
    }

    /// This session's QSOs under the callsign now on the air: all, and on this band.
    fn session_counts(&self) -> (u32, u32) {
        let call = self.cfg.normalized_call();
        let band = self.cur_band();
        let ours = || self.session.iter().filter(|(c, _)| *c == call);
        let on_band = ours().filter(|(_, b)| b.eq_ignore_ascii_case(band)).count();
        (ours().count() as u32, on_band as u32)
    }

    /// The callsign on the air changed: stop, and start afresh as the new one.
    fn apply_identity(&mut self) {
        let call = self.cfg.normalized_call();
        self.stop_run();
        self.halt_by_operator();
        self.queue.clear_active();
        self.qso.clear_dx();
        self.am.clear();
        self.am_active = None;
        self.gave_up.clear();
        self.last_id = None;
        self.qso.my_call = call.clone();
        self.qso.rebuild_messages();
        self.decoder = DecoderWorker::spawn(call.clone(), self.cfg.depth, self.mode);
        self.psk.set_station(call.clone(), self.cfg.normalized_grid());
        if self.heard_client.is_some() {
            self.stop_heard();
            self.heard = crate::heardme::HeardStore::new();
            self.start_heard();
        }
        self.log(format!("now on the air as {call}; TX halted (T to resume)"));
    }

    /// Our own call, if it is due to be sent: at 45 minutes it replaces a CQ, at
    /// 55 any message. An event call must be accompanied by ours once an hour.
    fn id_due(&self) -> Option<String> {
        let home = self.cfg.home_call();
        // Only a 1x1 call has to be accompanied by ours.
        if !crate::logbook::is_one_by_one(&self.cfg.normalized_call()) {
            return None;
        }
        let after = if self.qso.active_tx == TxSlot::Tx6 { 45 } else { 55 };
        self.last_id
            .map_or(true, |t| t.elapsed() >= Duration::from_secs(after * 60))
            .then(|| format!("DE {home}"))
    }

    /// Change logs and take worked-before from the new one only.
    fn switch_log(&mut self, path: std::path::PathBuf) -> String {
        let warning = self.use_log(path);
        self.queue.worked_days.clear();
        match load_adif_worked(&self.cfg.adif) {
            Ok(list) => {
                self.log_total = list.len() as u32;
                for (call, band, _, day) in list {
                    if !day.is_empty() {
                        self.queue.worked_days.insert((call, band, day));
                    }
                }
            }
            Err(e) => self.log(format!("ADIF load failed: {e}")),
        }
        self.state_dirty = true;
        warning
    }

    fn toggle_collapsed(&mut self, name: &str) -> String {
        if !self.collapsed.toggle(name) {
            return format!("usage: collapse <{}|none>", SECTIONS.join("|"));
        }
        let how = if self.collapsed.has(name) { "collapsed" } else { "open" };
        format!("{} {how}", name.to_ascii_lowercase())
    }

    /// Keys that act on a pane's list do nothing while it cannot be seen.
    fn blocked_by_collapse(&self, key: KeyCode) -> bool {
        if !self.collapsed.has(self.focused.section()) {
            return false;
        }
        match key {
            KeyCode::Up | KeyCode::Down | KeyCode::Left | KeyCode::Right => true,
            KeyCode::Home | KeyCode::End | KeyCode::Delete | KeyCode::Enter => true,
            KeyCode::Char('+') => self.focused == Pane::RecentCqs,
            KeyCode::Char('d') => self.focused == Pane::Queue,
            KeyCode::Char(c) => "xXmtbohjkgGKJ[]0123456789".contains(c),
            _ => false,
        }
    }

    /// Run mode shows the answering machine in place of the queue and Recent CQs.
    fn pane_shown(&self, pane: Pane) -> bool {
        match pane {
            Pane::Queue | Pane::RecentCqs => self.run.is_none(),
            Pane::Answering => self.run.is_some() || !self.am.is_empty(),
            Pane::BandActivity | Pane::TxMessages => true,
        }
    }

    fn toggle_run(&mut self) -> String {
        if self.run.is_some() {
            self.stop_run();
            "RUN off".into()
        } else {
            self.start_run(None)
        }
    }

    fn resume_operating_state(&mut self) {
        if self.run.is_some() {
            self.try_queue_pick();
        } else if self.queue.armed {
            self.try_queue_pick();
        } else if self.return_to_cq {
            let dir = self.qso.cq_directive.clone();
            self.qso.start_cq(dir);
        }
    }

    fn on_drop_or_delete(&mut self) {
        if !self.qso.dx_call.is_empty() || self.queue.active_call.is_some() {
            let msg = self.drop_current_qso();
            self.status_msg = Some(msg);
        } else if self.focused == Pane::Queue {
            self.remove_selected();
        } else {
            self.status_msg = Some("no active QSO to drop".into());
        }
    }

    pub fn drop_current_qso(&mut self) -> String {
        let dropped = if !self.qso.dx_call.is_empty() {
            self.qso.dx_call.clone()
        } else if let Some(ref c) = self.queue.active_call {
            c.clone()
        } else {
            return "no active QSO to drop".into();
        };
        if self.queue.active_call.is_some() {
            self.queue.skip_active();
        }
        self.halt_tx_now();
        self.qso.clear_dx();
        self.resume_operating_state();

        let next = if self.queue.armed {
            match &self.queue.active_call {
                Some(c) => format!("armed -> calling {c}"),
                None => "armed (watching queue)".into(),
            }
        } else if self.return_to_cq {
            "returning to CQ".into()
        } else {
            "idle".into()
        };
        let msg = format!("dropped {dropped} — {next}");
        self.log(msg.clone());
        msg
    }

    fn remove_selected(&mut self) {
        if self.focused == Pane::Answering {
            if let Some(call) = self.am.entries.get(self.am_sel).map(|e| e.call.clone()) {
                self.am.remove(&call);
                self.log(format!("AM: removed {call}"));
                self.status_msg = Some(format!("removed {call} from the answering machine"));
                self.am_sel = self.am_sel.min(self.am.len().saturating_sub(1));
            }
            return;
        }
        if self.focused != Pane::Queue {
            return;
        }
        if let Some((k, call)) = self.selected_queue_call() {
            let r = self.queue.remove(&call, Some(k));
            self.state_dirty = true;
            self.log(format!("QUEUE: {r}"));
            self.status_msg = Some(r);
            // Keep the highlight on the next line instead of jumping.
            let len = self.queue_rows().len();
            self.queue_sel = self.queue_sel.min(len.saturating_sub(1));
        }
    }

    fn move_selected_entry(&mut self, delta: isize) {
        if self.focused != Pane::Queue {
            return;
        }
        if self.queue.sort != QueueSort::Manual {
            self.status_msg = Some("Manual reorder needs sort 0:Manual (press 0 in the Queue pane)".into());
            return;
        }
        if let Some((k, call)) = self.selected_queue_call() {
            let r = self.queue.move_entry(&call, delta, Some(k));
            self.state_dirty = true;
            self.status_msg = Some(r);
            let len = self.queue_rows().len();
            if len > 0 {
                self.queue_sel = (self.queue_sel as isize + delta).clamp(0, len as isize - 1) as usize;
            }
        }
    }

    fn open_add_modal(&mut self) {
        // Manual add: always starts blank (arrow keys add the highlighted station directly).
        self.modal = ModalState::AddCall {
            call: String::new(),
            note: String::new(),
            band: String::new(),
            mode: String::new(),
            field_idx: 0,
        };
    }

    /// Add `call` to the wildcard queue (no-op message if it is already there).
    fn quick_add(&mut self, call: &str) {
        if call.is_empty() || call.contains('<') {
            self.status_msg = Some("no usable callsign to add".into());
            return;
        }
        if self.is_queued(call) {
            self.status_msg = Some(format!("{call} is already in the queue"));
            return;
        }
        let r = self.queue.add(call, "", QueueKey::any());
        self.state_dirty = true;
        self.log(format!("QUEUE: {r}"));
        self.status_msg = Some(r);
    }

    /// Queue every station currently listed in Recent CQs (as shown: respects the
    /// hide-worked filter), skipping our own call and anything already queued.
    fn add_all_cqs(&mut self) -> String {
        let my = self.cfg.normalized_call();
        let calls: Vec<String> = self
            .queue
            .sorted_recent_cqs(Instant::now())
            .iter()
            .map(|c| c.call.clone())
            .collect();
        let (mut added, mut skipped) = (0usize, 0usize);
        for c in calls {
            if c == my || c.contains('<') || self.is_queued(&c) {
                skipped += 1;
                continue;
            }
            self.queue.add(&c, "", QueueKey::any());
            added += 1;
        }
        if added > 0 {
            self.state_dirty = true;
        }
        let r = format!("queued {added} from Recent CQs ({skipped} skipped)");
        self.log(format!("QUEUE: {r}"));
        r
    }

    /// Right/Left arrows.
    /// - Recent CQs: Right adds the highlighted station to the queue, Left removes it.
    /// - Band Activity: Right adds the station that sent the message (the caller),
    ///   Left adds the station it was addressed to (the target).
    fn arrow_add(&mut self, right: bool) {
        match self.focused {
            // Run mode keeps no queue: the sender goes on the answering machine.
            Pane::BandActivity if right && self.run.is_some() => self.add_to_answering(),
            Pane::RecentCqs => {
                let Some(call) = self
                    .queue
                    .sorted_recent_cqs(Instant::now())
                    .get(self.cq_sel)
                    .map(|c| c.call.clone())
                else {
                    return;
                };
                if right {
                    self.quick_add(&call);
                } else if self.is_queued(&call) {
                    let r = self.queue.remove(&call, None);
                    self.state_dirty = true;
                    self.log(format!("QUEUE: {r}"));
                    self.status_msg = Some(r);
                } else {
                    self.status_msg = Some(format!("{call} is not in the queue"));
                }
            }
            Pane::BandActivity => {
                let Some(row) = self.selected_decode().cloned() else { return };
                let my = self.cfg.normalized_call();
                let call = match parse_ft8_message(&row.message) {
                    ParsedMessage::Cq { call, .. } if right => Some(call),
                    ParsedMessage::Directed { from, .. } if right => Some(from),
                    ParsedMessage::Directed { to, .. } if !right => Some(to),
                    _ => None,
                };
                match call {
                    Some(c) if c == my => self.status_msg = Some("that is your own call".into()),
                    Some(c) => self.quick_add(&c),
                    None => {
                        self.status_msg = Some(if right {
                            "no sending station in that message".into()
                        } else {
                            "no target station in that message (e.g. CQ)".into()
                        })
                    }
                }
            }
            _ => {}
        }
    }

    /// Put the station that sent the selected decode on the answering machine. One
    /// already worked today is answered but not logged a second time.
    fn add_to_answering(&mut self) {
        let Some(row) = self.selected_decode().cloned() else { return };
        let my = self.cfg.normalized_call();
        let (call, payload) = match parse_ft8_message(&row.message) {
            _ if row.kind == DecodeKind::MyTx => (String::new(), None),
            ParsedMessage::Cq { call, grid, .. } => (call, grid.map(DirectedPayload::Grid)),
            ParsedMessage::Directed { to, from, payload } => {
                let to_me = to == my && crate::answering::AnsweringMachine::is_call(&payload);
                (from, to_me.then_some(payload))
            }
            ParsedMessage::FreeText(_) => (String::new(), None),
        };
        let msg = if call.is_empty() || call.contains('<') {
            "no sending station in that message".to_string()
        } else if call == my {
            "that is your own call".into()
        } else if self.am.disabled {
            "answering machine is OFF (W)".into()
        } else if self.qso.dx_call == call && self.is_busy() {
            format!("already working {call}")
        } else if self.am.entries.iter().any(|e| e.call == call) {
            format!("{call} is already on the answering machine")
        } else {
            // With nothing from them to us, open with a signal report.
            let payload = payload
                .or_else(|| row.grid.clone().map(DirectedPayload::Grid))
                .unwrap_or_else(|| DirectedPayload::Grid(String::new()));
            let worked = self.queue.was_worked_today(&call, self.cur_band());
            self.am.observe(&call, &payload, row.snr_db, row.freq_hz, row.is_even, Instant::now());
            if worked {
                self.am.mark_repeat(&call);
            }
            let note = if worked { " (B4: worked today)" } else { "" };
            let msg = format!("AM: added {call}{note}");
            self.log(msg.clone());
            self.try_answering_machine();
            msg
        };
        self.status_msg = Some(msg);
    }

    fn on_enter(&mut self) {
        match self.focused {
            Pane::BandActivity => {
                let Some(row) = self.selected_decode().cloned() else { return };
                if row.kind == DecodeKind::MyTx {
                    return;
                }
                let my = self.cfg.normalized_call();
                if let ParsedMessage::Directed { to, from, payload } = parse_ft8_message(&row.message) {
                    if to == my && from != my {
                        self.resume_tx();
                        self.queue.clear_active();
                        let already_logged = self.queue.was_worked_today(&from, self.cur_band());
                        let rec = self.qso.start_reply_to_directed(
                            &from,
                            &payload,
                            row.snr_db,
                            row.freq_hz,
                            row.is_even,
                            already_logged,
                            self.radio_state.dial_freq_hz,
                            self.mode,
                        );
                        if let Some(rec) = rec {
                            self.record_logged_qso(rec);
                        }
                        let slot = self.qso.active_tx.label();
                        let msg = format!(
                            "replying to {from} ({slot}: {})",
                            self.qso.current_tx_message()
                        );
                        self.log(msg.clone());
                        self.status_msg = Some(msg);
                        return;
                    }
                }
                let Some(call) = row.call.clone() else {
                    self.status_msg = Some("no callsign in selected message".into());
                    return;
                };
                self.call_station(&call, row.grid.as_deref(), row.snr_db, row.freq_hz, row.is_even);
            }
            Pane::RecentCqs => {
                let cqs = self.queue.sorted_recent_cqs(Instant::now());
                if let Some(cq) = cqs.get(self.cq_sel) {
                    self.call_station(&cq.call, cq.grid.as_deref(), cq.snr, cq.df, cq.is_even);
                }
            }
            Pane::Answering => {
                // Answer the highlighted caller right now, preempting whatever is in progress.
                if self.tx_lockout.is_some() {
                    self.status_msg = Some("TX is locked out (press T to clear)".into());
                    return;
                }
                let Some(call) = self.am.entries.get(self.am_sel).map(|e| e.call.clone()) else { return };
                if let Some(e) = self.am.take(&call) {
                    self.resume_tx();
                    self.halt_tx_now();
                    self.queue.clear_active();
                    self.qso.clear_dx();
                    self.awaiting_final = None;
                    self.answer_caller(e);
                }
                self.am_sel = self.am_sel.min(self.am.len().saturating_sub(1));
            }
            Pane::Queue => {
                let Some((_, call)) = self.selected_queue_call() else { return };
                match self.queue.recent_cqs.get(&call).cloned() {
                    Some(cq) => self.call_station(&cq.call, cq.grid.as_deref(), cq.snr, cq.df, cq.is_even),
                    None => self.status_msg = Some(format!("{call} not heard yet")),
                }
            }
            Pane::TxMessages => {
                self.qso.active_tx = TxSlot::ALL[self.tx_sel.min(5)];
                self.qso.step_attempts = 0;
                self.status_msg = Some(format!("TX slot {}", self.qso.active_tx.label()));
            }
        }
    }

    /// Start the PSK Reporter MQTT subscription for my callsign (opt-in).
    fn start_heard(&mut self) {
        let call = self.cfg.normalized_call();
        if call.is_empty() {
            self.heard_status = "set your callsign first".into();
            return;
        }
        if self.heard_client.is_none() {
            self.heard_client = Some(crate::heardme::HeardMeClient::spawn(&call));
            self.heard_status = "connecting".into();
            self.log(format!(
                "HEARD ME: subscribing to {}:{} for {call} (callsign is sent to the public feed)",
                crate::heardme::DEFAULT_HOST,
                crate::heardme::DEFAULT_PORT
            ));
        }
    }

    fn stop_heard(&mut self) {
        if let Some(mut c) = self.heard_client.take() {
            c.stop();
            self.log("HEARD ME: stopped".into());
        }
        self.heard_live = false;
        self.heard_status.clear();
    }

    fn drain_heard(&mut self) {
        let mut events = Vec::new();
        if let Some(c) = &self.heard_client {
            while let Ok(ev) = c.rx.try_recv() {
                events.push(ev);
            }
        }
        let call = self.cfg.normalized_call();
        let grid = self.cfg.normalized_grid();
        // The top row follows the newest report; any other row stays on its station.
        let held = match self.modal {
            ModalState::HeardMe { sel } if sel > 0 => {
                self.heard.sorted().get(sel).map(|s| (s.call.clone(), s.band.clone(), s.mode.clone()))
            }
            _ => None,
        };
        for ev in events {
            match ev {
                crate::heardme::HeardEvent::Status { live, detail } => {
                    if live != self.heard_live || detail != self.heard_status {
                        self.log(format!("HEARD ME: {detail}"));
                    }
                    self.heard_live = live;
                    self.heard_status = detail;
                }
                crate::heardme::HeardEvent::Spot(raw) => {
                    self.heard.add(&raw, &call, &grid);
                }
            }
        }
        self.heard.prune(unix_now() as i64);
        if let Some((call, band, mode)) = held {
            let now_at = self
                .heard
                .sorted()
                .iter()
                .position(|s| s.call == call && s.band == band && s.mode == mode);
            if let Some(sel) = now_at {
                self.modal = ModalState::HeardMe { sel };
            }
        }
    }

    fn heard_view(&self) -> HeardView {
        let now = unix_now() as i64;
        HeardView {
            enabled: self.heard_client.is_some(),
            live: self.heard_live,
            status: self.heard_status.clone(),
            spots: self.heard.sorted(),
            summary: self.heard.band_summary(now, crate::heardme::SUMMARY_WINDOW_S),
            total: self.heard.total,
            me: crate::queue::grid_to_latlon(&self.cfg.normalized_grid()),
            now_unix: now,
        }
    }

    fn toggle_heard(&mut self) -> String {
        if self.heard_client.is_some() {
            self.cfg.heard_me = false;
            self.stop_heard();
            "Heard Me OFF".into()
        } else {
            self.cfg.heard_me = true;
            self.start_heard();
            if self.heard_client.is_some() {
                "Heard Me ON: your callsign is sent to mqtt.pskreporter.info (:save to persist)".into()
            } else {
                "Heard Me needs a callsign".into()
            }
        }
    }

    fn set_units(&mut self, units: Units) -> String {
        self.cfg.units = units;
        format!("distances in {} ({})", units.suffix(), units.name())
    }

    fn set_max_swr(&mut self, x: f32) -> String {
        self.cfg.max_swr = x;
        if x == 0.0 {
            "max SWR: OFF (no limit!) — :save to persist".into()
        } else {
            format!("max SWR {x:.2}:1 — :save to persist")
        }
    }

    /// Move the SWR limit by `delta`. Never below 1.0, and never switches an off limit on.
    fn adjust_max_swr(&mut self, delta: f32) -> String {
        if self.cfg.max_swr <= 0.0 {
            return "max SWR is off; set it first, e.g. :swr 2.0".into();
        }
        // Round so repeated steps don't drift (1.9999999).
        let next = ((self.cfg.max_swr + delta) * 100.0).round() / 100.0;
        self.set_max_swr(next.max(1.0))
    }

    // ------------------------------------------------------------- logbook

    fn open_logbook(&mut self) {
        self.load_logbook(0, None);
        self.modal = ModalState::Logbook { log_sel: 0, qso_sel: 0, on_logs: false, prompt: None };
    }

    /// Re-read the log list and the QSOs of log `sel`.
    fn load_logbook(&mut self, sel: usize, message: Option<String>) {
        let (logs, mut error) = crate::logbook::list(&self.cfg.adif);
        let mut qsos = Vec::new();
        if let Some(log) = logs.get(sel).filter(|l| !l.missing) {
            match crate::logbook::read_qsos(&log.path) {
                Ok(q) => qsos = q,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => error = Some(format!("cannot read {}: {e}", log.path.display())),
            }
        }
        self.logbook = Some(std::sync::Arc::new(LogbookView { logs, qsos, error, message }));
    }

    fn handle_logbook_key(
        &mut self,
        key: KeyEvent,
        mut log_sel: usize,
        mut qso_sel: usize,
        mut on_logs: bool,
        mut prompt: Option<LogPrompt>,
    ) {
        let Some(view) = self.logbook.clone() else {
            self.modal = ModalState::None;
            return;
        };
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if let Some(p) = prompt.as_mut() {
            match key.code {
                KeyCode::Esc => prompt = None,
                KeyCode::Backspace => {
                    p.input.pop();
                }
                KeyCode::Char('u') if ctrl => p.input.clear(),
                KeyCode::Char(c) if !ctrl => p.input.push(c),
                KeyCode::Enter => {
                    let result = if p.new_log {
                        self.new_log(&p.input)
                    } else {
                        match view.logs.get(log_sel) {
                            Some(l) => self.rename_log(&l.path.clone(), &p.input),
                            None => Err("no log selected".into()),
                        }
                    };
                    let message = match result {
                        Ok(m) => {
                            if p.new_log {
                                (log_sel, qso_sel) = (0, 0);
                            }
                            prompt = None;
                            m
                        }
                        // Keep the prompt so the name can be fixed.
                        Err(e) => format!("failed: {e}"),
                    };
                    self.log(format!("logbook: {message}"));
                    self.status_msg = Some(message.clone());
                    self.load_logbook(log_sel, Some(message));
                }
                _ => {}
            }
        } else {
            let len = if on_logs { view.logs.len() } else { view.qsos.len() };
            let sel = if on_logs { log_sel } else { qso_sel };
            let last = len.saturating_sub(1);
            let moved = match key.code {
                KeyCode::Down | KeyCode::Char('j') => Some((sel + 1).min(last)),
                KeyCode::Up | KeyCode::Char('k') => Some(sel.saturating_sub(1)),
                KeyCode::Home | KeyCode::Char('g') => Some(0),
                KeyCode::End | KeyCode::Char('G') => Some(last),
                _ => None,
            };
            match (moved, key.code) {
                (Some(new), _) if on_logs => {
                    if new != log_sel {
                        (log_sel, qso_sel) = (new, 0);
                        self.load_logbook(log_sel, None);
                    }
                }
                (Some(new), _) => qso_sel = new,
                (None, KeyCode::Tab | KeyCode::BackTab) => on_logs = !on_logs,
                (None, KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('L')) => {
                    self.modal = ModalState::None;
                    self.logbook = None;
                    return;
                }
                // Halting must work from here too.
                (None, KeyCode::Char('H')) => self.handle_char('H'),
                (None, KeyCode::Char('r')) => {
                    if let Some(l) = view.logs.get(log_sel) {
                        on_logs = true;
                        prompt = Some(LogPrompt { new_log: false, input: crate::logbook::dated_name(&l.path) });
                    }
                }
                (None, KeyCode::Char('n')) => {
                    prompt = Some(LogPrompt {
                        new_log: true,
                        input: crate::logbook::new_log_name(&self.cfg.adif),
                    });
                }
                _ => {}
            }
        }
        self.modal = ModalState::Logbook { log_sel, qso_sel, on_logs, prompt };
    }

    /// Rename a log file; renaming the active one moves logging to the new name.
    fn rename_log(&mut self, target: &std::path::Path, name: &str) -> Result<String, String> {
        let active = std::path::absolute(&self.cfg.adif).unwrap_or_else(|_| self.cfg.adif.clone());
        let new = crate::logbook::rename(&self.cfg.adif, target, name)?;
        let shown = new.file_name().unwrap_or_default().to_string_lossy().into_owned();
        if active == std::path::absolute(target).unwrap_or_else(|_| target.to_path_buf()) {
            let warning = self.use_log(new);
            return Ok(format!("log renamed to {shown}{warning}"));
        }
        Ok(format!("log renamed to {shown}"))
    }

    /// Close the active log into `logbooks/` and start a new one.
    fn new_log(&mut self, name: &str) -> Result<String, String> {
        let (archived, new) = crate::logbook::rotate(&self.cfg.adif, name)?;
        let shown = new.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let warning = self.use_log(new);
        self.log_total = 0;
        Ok(format!("new log {shown}; previous one moved to {}{warning}", archived.display()))
    }

    /// Log to `path` from now on, and remember it in the config. Returns any warning.
    fn use_log(&mut self, path: std::path::PathBuf) -> String {
        let was = self.cfg.normalized_call();
        self.cfg.adif = path;
        if self.cfg.normalized_call() != was {
            self.apply_identity();
        }
        let activating = crate::logbook::activation_ref(&self.cfg.adif).is_some()
            || crate::logbook::activation_event(&self.cfg.adif).is_some();
        if !activating {
            if let Some(grid) = self.cfg.home_grid.take() {
                self.set_grid(&grid);
            }
        }
        self.queue.worked_awards = Worked::load(&self.cfg.adif);
        self.log_days = load_adif_worked(&self.cfg.adif)
            .map(|l| l.into_iter().map(|r| r.3).collect())
            .unwrap_or_default();
        let mut warning = String::new();
        if let Err(e) = self.qrz.set_pending_file(pending_path(&self.cfg.adif)) {
            warning = format!(" — could not move the pending QRZ uploads: {e}");
        }
        if self.adif_from_cli {
            warning.push_str(" — --adif will override this at the next start");
        }
        // `main` always sets the config path; without one there is nothing to update.
        let Some(config) = self.cfg.config.clone() else {
            return warning;
        };
        if self.keep_config_on_exit {
            warning.push_str(" — config unreadable, so the new log path is not saved");
            return warning;
        }
        // Change only the log path, so unsaved session settings stay unsaved.
        let saved = match UserSettings::load(&config) {
            Ok(mut s) => {
                s.home_log = self.cfg.home_log.clone();
                s.home_archive = self.cfg.home_archive.clone();
                s.grid = self.cfg.normalized_grid();
                s.home_grid = self.cfg.home_grid.clone();
                s.adif = std::path::absolute(&self.cfg.adif).unwrap_or_else(|_| self.cfg.adif.clone());
                s.save(&config)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => self.save_user_settings().map(|_| ()),
            Err(e) => Err(e),
        };
        if let Err(e) = saved {
            warning.push_str(&format!(" — could not save the log path to the config: {e}"));
        }
        warning
    }

    /// Keys inside the Heard Me screen.
    fn handle_heard_key(&mut self, key: KeyEvent, sel: usize) {
        let n = self.heard.len();
        let last = n.saturating_sub(1);
        let mut new_sel = sel.min(last);
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('Q') | KeyCode::Char('B') => {
                self.modal = ModalState::None;
                return;
            }
            KeyCode::Down | KeyCode::Char('j') => new_sel = (new_sel + 1).min(last),
            KeyCode::Up | KeyCode::Char('k') => new_sel = new_sel.saturating_sub(1),
            KeyCode::Home | KeyCode::Char('g') => new_sel = 0,
            KeyCode::End | KeyCode::Char('G') => new_sel = last,
            KeyCode::Char('c') | KeyCode::Char('C') => {
                let n = self.heard.clear();
                self.status_msg = Some(format!("Heard Me cleared ({n})"));
                new_sel = 0;
            }
            KeyCode::Char('u') | KeyCode::Char('U') => {
                let r = self.set_units(self.cfg.units.other());
                self.status_msg = Some(r);
            }
            KeyCode::Char('o') | KeyCode::Char('O') => {
                let r = self.toggle_heard();
                self.status_msg = Some(r);
            }
            _ => {}
        }
        self.modal = ModalState::HeardMe { sel: new_sel };
    }

    fn toggle_am(&mut self) -> String {
        if self.am.disabled {
            self.am.disabled = false;
            "answering machine ON".into()
        } else {
            self.am.disabled = true;
            let n = self.am.clear();
            if self.focused == Pane::Answering {
                self.focused = Pane::BandActivity;
            }
            format!("answering machine OFF (cleared {n})")
        }
    }

    /// Change queue mode; a real change empties the Recent CQs / Heard roster so it rebuilds fresh.
    fn set_hunt(&mut self, hunt: bool) {
        if self.queue.set_hunt(hunt) {
            self.cq_sel = 0;
            self.log(format!(
                "QUEUE: mode {} (roster cleared)",
                if hunt { "HUNT" } else { "POUNCE" }
            ));
        }
    }

    fn queue_mode_msg(&self) -> String {
        if self.queue.hunt {
            "Queue mode: HUNT (roster cleared; Heard lists every station, queued ones are called)".into()
        } else {
            "Queue mode: POUNCE (roster cleared; replies when a queued station's CQ is heard)".into()
        }
    }

    fn call_station(&mut self, call: &str, grid: Option<&str>, snr: i32, freq: f32, was_even: bool) {
        self.resume_tx();
        self.return_to_cq = false;
        self.queue.clear_active();
        self.qso.start_reply_to_cq(call, grid, snr, freq, was_even);
        self.log(format!("calling {call}"));
        self.status_msg = Some(format!("calling {call}"));
    }

    // ------------------------------------------------------------- commands

    pub fn apply_command(&mut self, line: &str) -> String {
        let line = line.trim().trim_start_matches(':').trim();
        let toks: Vec<&str> = line.split_whitespace().collect();
        let Some(&cmd) = toks.first() else {
            return "empty command".into();
        };
        let args = &toks[1..];
        let cmd = cmd.to_ascii_lowercase();

        match cmd.as_str() {
            "add" => {
                let Some(&call) = args.first() else { return "usage: add CALL [--band B] [--mode M] [note]".into() };
                let (mut band, mut mode) = (String::new(), String::new());
                let mut note: Vec<&str> = Vec::new();
                let mut i = 1;
                while i < args.len() {
                    match args[i] {
                        "--band" if i + 1 < args.len() => {
                            band = args[i + 1].to_string();
                            i += 2;
                        }
                        "--mode" if i + 1 < args.len() => {
                            mode = args[i + 1].to_string();
                            i += 2;
                        }
                        t => {
                            note.push(t);
                            i += 1;
                        }
                    }
                }
                self.state_dirty = true;
                self.queue.add(call, &note.join(" "), QueueKey::new(&band, &mode))
            }
            "del" | "rm" | "remove" => match args.first() {
                Some(c) => {
                    self.state_dirty = true;
                    self.queue.remove(c, None)
                }
                None => "usage: del CALL".into(),
            },
            "up" | "down" => match args.first() {
                Some(c) => {
                    self.state_dirty = true;
                    self.queue.move_entry(c, if cmd == "up" { -1 } else { 1 }, None)
                }
                None => format!("usage: {cmd} CALL"),
            },
            "bands" => match args.first().map(|a| a.to_ascii_lowercase()).as_deref() {
                Some("single" | "one") => self.set_single_band(true),
                Some("multi" | "all") => self.set_single_band(false),
                None => self.set_single_band(!self.single_band),
                _ => "usage: bands [single|multi]".into(),
            },
            "sort" => match args.first() {
                None => format!("Queue sort: {} (usage: :sort FIRST [THEN] with manual|called-low|called-high|loud|soft|near|far|lever|recent|oldest|final|random|wanted; key s opens the list)", self.queue.sort_label()),
                Some(_) => {
                    let order = args.join(" ");
                    match QueueSort::parse_order(&order) {
                        Some((first, then)) => {
                            self.set_queue_sort(first, then);
                            format!("Queue sort: {}", self.queue.sort_label())
                        }
                        None => format!("unknown sort '{order}'"),
                    }
                }
            },
            "view" | "layout" => match args.first() {
                Some(a) => match crate::view::ViewMode::parse(a) {
                    Some(m) => {
                        self.view_mode = m;
                        format!("view: {}", m.label())
                    }
                    None => "usage: view <auto|slim|full>".into(),
                },
                None => {
                    self.view_mode = self.view_mode.next();
                    format!("view: {}", self.view_mode.label())
                }
            },
            "am" | "answering" | "answering-machine" => match args.first().copied() {
                Some("off") => {
                    self.am.disabled = true;
                    let n = self.am.clear();
                    format!("answering machine OFF (cleared {n})")
                }
                Some("on") => {
                    self.am.disabled = false;
                    "answering machine ON".into()
                }
                Some("toggle") => self.toggle_am(),
                Some("clear") => format!("answering machine cleared ({})", self.am.clear()),
                None => format!(
                    "answering machine {}: {} waiting",
                    if self.am.disabled { "OFF" } else { "ON" },
                    self.am.len()
                ),
                Some("max" | "size") => match args.get(1).map(|a| a.to_ascii_lowercase()) {
                    None => format!("answering machine holds {}", fmt_am_max(self.am.max)),
                    Some(a) if a.starts_with("unlim") => self.set_am_max(0),
                    Some(a) => match a.parse::<usize>() {
                        Ok(n) => self.set_am_max(n),
                        Err(_) => "usage: am max <N|unlimited> (0 = unlimited)".into(),
                    },
                },
                Some("order") => match args.get(1).and_then(|a| AmOrder::parse(a)) {
                    Some(o) => self.set_am_order(o),
                    None => format!("usage: am order <recent|first|loud|weak|far> (now {})", self.am.order.name()),
                },
                _ => "usage: am [on|off|toggle|clear|max N|order NAME]".into(),
            },
            "add-cqs" | "add-all" => self.add_all_cqs(),
            "clear-activity" | "clear-decodes" => {
                let n = self.decodes.len();
                self.decodes.clear();
                self.decode_sel = 0;
                format!("Band Activity cleared ({n})")
            }
            "clear" => {
                self.state_dirty = true;
                match args.first() {
                    Some(a) => {
                        let (b, m) = a.split_once('/').unwrap_or((a, "ANY"));
                        self.queue.clear(Some(QueueKey::new(b, m)))
                    }
                    None => self.queue.clear(None),
                }
            }
            "lever" => match args.first() {
                Some(d) => {
                    let w = match args.get(1) {
                        Some(w) => match w.parse::<i32>() {
                            Ok(w) => w,
                            Err(_) => return format!("bad weight '{w}'"),
                        },
                        None => 100,
                    };
                    self.state_dirty = true;
                    let r = self.queue.set_lever(d, w);
                    if self.queue.uses_sort(QueueSort::Lever) {
                        r
                    } else {
                        format!("{r} (levers only order the queue in sort 7:Lever)")
                    }
                }
                None => "usage: lever DIR [WEIGHT]".into(),
            },
            "cq-slot" => {
                match args.first().map(|a| a.to_ascii_lowercase()).as_deref() {
                    Some("even") => self.cfg.cq_odd = false,
                    Some("odd") => self.cfg.cq_odd = true,
                    None => {}
                    Some(_) => return "usage: cq-slot [even|odd]".into(),
                }
                let slot = if self.cfg.cq_odd { "odd" } else { "even" };
                format!("a new CQ or Run starts on {slot} slots (E flips the current one; :save to keep)")
            }
            "event-upload" => {
                match args.first().map(|a| a.to_ascii_lowercase()).as_deref() {
                    Some("on" | "1" | "true") => self.cfg.event_upload = true,
                    Some("off" | "0" | "false") => self.cfg.event_upload = false,
                    None => {}
                    Some(_) => return "usage: event-upload [on|off]".into(),
                }
                if self.cfg.event_upload {
                    "special event contacts upload to QRZ (never under an event callsign; :save to keep)".into()
                } else {
                    "special event contacts stay in the event log (no QRZ upload)".into()
                }
            }
            "lever-unqueued" => {
                match args.first().map(|a| a.to_ascii_lowercase()).as_deref() {
                    Some("on" | "1" | "true") => self.queue.lever_unqueued = true,
                    Some("off" | "0" | "false") => self.queue.lever_unqueued = false,
                    None => {}
                    Some(_) => return "usage: lever-unqueued [on|off]".into(),
                }
                let state = if self.queue.lever_unqueued { "ON" } else { "OFF" };
                let note = if self.queue.sort == QueueSort::Lever { "" } else { " (applies in sort 7:Lever)" };
                format!("call unqueued lever matches: {state}{note}")
            }
            "awards" => {
                if args.is_empty() {
                    let rows = self.queue_rows();
                    let wanted = rows.iter().filter(|(k, e)| self.queue.wanted_tag(k, e).is_some()).count();
                    return format!(
                        "awards: {} — {wanted} of {} queued wanted on {}",
                        Award::list_name(&self.queue.awards),
                        rows.len(),
                        self.cur_band()
                    );
                }
                match Award::parse_list(&args.join(" ")) {
                    Some(list) => {
                        self.queue.awards = list;
                        format!("awards: {} (:save to persist)", Award::list_name(&self.queue.awards))
                    }
                    None => "usage: awards [a250 was dxcc grid wpx]".into(),
                }
            }
            "unlever" => match args.first() {
                Some(d) => {
                    self.state_dirty = true;
                    self.queue.remove_lever(d)
                }
                None => "usage: unlever DIR".into(),
            },
            "queue-mode" | "hunt" | "pounce" => {
                let arg = if cmd == "queue-mode" { args.first().copied() } else { Some(cmd.as_str()) };
                match arg.map(|a| a.to_ascii_lowercase()).as_deref() {
                    Some("hunt") => self.set_hunt(true),
                    Some("pounce") => self.set_hunt(false),
                    None => self.set_hunt(!self.queue.hunt),
                    _ => return "usage: queue-mode [pounce|hunt]".into(),
                }
                self.queue_mode_msg()
            }
            "arm" => {
                self.arm_queue();
                "queue ARMED".into()
            }
            "disarm" => {
                self.queue.armed = false;
                "queue DISARMED".into()
            }
            "halt" => {
                self.halt_by_operator();
                self.queue.clear_active();
                "TX halted".into()
            }
            "drop" => self.drop_current_qso(),
            "skip" => {
                self.skip_current();
                self.status_msg.take().unwrap_or_else(|| "skipped".into())
            }
            "run" => match args.first().map(|s| s.to_ascii_lowercase()).as_deref() {
                None => self.toggle_run(),
                Some("off") => {
                    self.stop_run();
                    "RUN off".into()
                }
                Some("on") => self.start_run(args.get(1).copied()),
                Some(_) => self.start_run(args.first().copied()),
            },
            "collapse" => match args.first().copied() {
                Some(a) if a.eq_ignore_ascii_case("none") => {
                    self.collapsed = Collapsed::default();
                    "all panes open".into()
                }
                Some(a) => self.toggle_collapsed(a),
                None if self.collapsed.is_empty() => format!("usage: collapse <{}|none>", SECTIONS.join("|")),
                None => format!("collapsed: {}", self.collapsed.list()),
            },
            "act" | "activate" | "park" if args.is_empty() => {
                self.open_activate();
                "activation form".into()
            }
            "act" | "activate" | "park" => self.activate(&args),
            "grid" => match args.first().map(|g| g.to_ascii_uppercase()) {
                Some(g) if crate::queue::grid_to_latlon(&g).is_some() => {
                    self.set_grid(&g);
                    format!("grid {} (:save to keep)", self.cfg.normalized_grid())
                }
                Some(_) => "usage: grid <like EM28>".into(),
                None => format!("grid {}", self.cfg.normalized_grid()),
            },
            "cq-every" => {
                let parsed = match &args[..] {
                    [off] if off.eq_ignore_ascii_case("off") => Some((0, 0)),
                    [q, m] => q.parse::<u32>().ok().zip(m.parse::<u64>().ok()),
                    _ => None,
                };
                let shown = |q: u32, m: u64| match (q, m) {
                    (0, 0) => "interval CQ off".to_string(),
                    (q, 0) => format!("interval CQ every {q} QSOs"),
                    (0, m) => format!("interval CQ every {m} min"),
                    (q, m) => format!("interval CQ every {q} QSOs or {m} min"),
                };
                match parsed {
                    Some((q, m)) => {
                        (self.cfg.cq_every_qsos, self.cfg.cq_every_min) = (q, m);
                        format!("{} (:save to keep)", shown(q, m))
                    }
                    None => format!(
                        "usage: cq-every <QSOS> <MINUTES> | off (0 = off; now: {})",
                        shown(self.cfg.cq_every_qsos, self.cfg.cq_every_min)
                    ),
                }
            }
            "man" | "manual" | "help" => {
                self.modal = ModalState::Manual(ManualView::open(&args.join(" ")));
                "manual".into()
            }
            "cmd-history" => match args.first().map(|a| a.parse::<usize>()) {
                Some(Ok(n)) if n <= 500 => {
                    self.cfg.cmd_history = n;
                    self.trim_history();
                    format!("command history keeps {n} (:save to keep)")
                }
                _ => format!("usage: cmd-history <0-500> (now {})", self.cfg.cmd_history),
            },
            "run-timeout" => match args.first().map(|a| a.parse::<u64>()) {
                Some(Ok(m)) => {
                    self.cfg.run_timeout = m;
                    self.last_key = Instant::now();
                    self.idle_since = None;
                    if m == 0 { "Run watchdog OFF".into() } else { format!("Run pauses after {m} min without a key press") }
                }
                _ => format!("usage: run-timeout <MINUTES> (0 = off; now {})", self.cfg.run_timeout),
            },
            "cq" if self.run.is_some() => self.start_run(args.first().copied()),
            "cq" => {
                self.resume_tx();
                self.return_to_cq = true;
                self.queue.clear_active();
                self.qso.tx_even = !self.cfg.cq_odd;
                self.qso.start_cq(args.first().map(|s| s.to_string()));
                match args.first() {
                    Some(d) => format!("calling CQ {}", d.to_ascii_uppercase()),
                    None => "calling CQ".into(),
                }
            }
            "freq" => {
                let Some(v) = args.first().and_then(|s| s.parse::<f64>().ok()).filter(|v| *v > 0.0) else {
                    return "usage: freq <Hz|kHz|MHz>".into();
                };
                let hz = if v < 1_000.0 {
                    v * 1e6
                } else if v < 1e6 {
                    v * 1e3
                } else {
                    v
                }
                .round() as u64;
                self.command_freq(hz);
                format!("dial {hz} Hz ({})", freq_to_band(hz))
            }
            "band" => {
                let Some(b) = args.first() else { return "usage: band <20m|40m|...>".into() };
                match band_dial_freq(b, self.mode) {
                    Some(f) if canon_band(b) != "ANY" => {
                        self.command_freq(f);
                        format!("band {} @ {f} Hz", canon_band(b))
                    }
                    _ => format!("unknown band '{b}'"),
                }
            }
            "mode" => match args.first().and_then(|s| parse_digital_mode(s)) {
                Some(m) => {
                    self.set_mode(m);
                    format!("mode {}", mode_name(m))
                }
                None => "usage: mode <ft8|ft4>".into(),
            },
            "tx-freq" | "rx-freq" => match args.first() {
                Some(&"auto" | &"clear" | &"rec") if cmd == "tx-freq" => {
                    self.apply_recommended_tx_freq()
                }
                Some(s) => match s.parse::<f32>().ok() {
                    Some(f) if (200.0..=2800.0).contains(&f) => {
                        if cmd == "tx-freq" {
                            self.qso.tx_freq_hz = f;
                        } else {
                            self.qso.rx_freq_hz = f;
                        }
                        format!("{cmd} {f:.0} Hz")
                    }
                    _ => format!(
                        "usage: {cmd} {}",
                        if cmd == "tx-freq" { "<200..2800|auto>" } else { "<200..2800>" }
                    ),
                },
                None => format!(
                    "usage: {cmd} {}",
                    if cmd == "tx-freq" { "<200..2800|auto>" } else { "<200..2800>" }
                ),
            },
            "clear-freq" | "rec-freq" | "auto-tx" => self.apply_recommended_tx_freq(),
            "invert-activity" | "flip-activity" | "band-order" => {
                self.cfg.invert_band_activity = !self.cfg.invert_band_activity;
                if !self.decodes.is_empty() {
                    self.decode_sel = (self.decodes.len() - 1).saturating_sub(self.decode_sel);
                }
                if self.cfg.invert_band_activity {
                    "band activity: oldest on top (inverted)".into()
                } else {
                    "band activity: newest on top".into()
                }
            }
            "tx-turns" | "max-attempts" | "attempts" => match args.first().and_then(|s| s.parse::<u32>().ok()) {
                Some(n) => {
                    self.queue.tx_turn_limit = n;
                    self.qso.max_step_attempts = n;
                    format!("tx-turns {n}")
                }
                None => format!("usage: {cmd} <N>"),
            },
            "silence-timeout" => match args.first().and_then(|s| s.parse::<u64>().ok()) {
                Some(n) => {
                    self.queue.silence_timeout_s = n;
                    format!("silence-timeout {n}s")
                }
                None => "usage: silence-timeout <S>".into(),
            },
            "queue-max-calls" => match args.first().and_then(|s| s.parse::<u32>().ok()) {
                Some(n) => {
                    self.queue.max_calls = n;
                    format!("queue: remove after {}", fmt_max_calls(n))
                }
                None => "usage: queue-max-calls <N> (0 = never)".into(),
            },
            "queue-expire" => match args.first().and_then(|s| s.parse::<u64>().ok()) {
                Some(n) => {
                    self.queue.expire_s = n;
                    format!("queue: remove if unheard {}", fmt_expire(n))
                }
                None => "usage: queue-expire <SEC> (0 = never)".into(),
            },
            "max-watts" | "max-power" => match args.first().and_then(|s| s.parse::<f32>().ok()) {
                Some(w) if w >= 0.0 => {
                    self.cfg.max_tx_watts = w;
                    if w == 0.0 {
                        "max TX watts: OFF (no limit!) — :save to persist".into()
                    } else {
                        format!("max TX watts {w:.1}W — :save to persist")
                    }
                }
                _ => format!("usage: {cmd} <WATTS> (0 = off; now {:.1})", self.cfg.max_tx_watts),
            },
            "max-swr" => match args.first().and_then(|s| s.parse::<f32>().ok()) {
                Some(x) if x == 0.0 || x >= 1.0 => self.set_max_swr(x),
                _ => format!("usage: {cmd} <SWR> (0 = off; now {:.2})", self.cfg.max_swr),
            },
            "swr" => match args.first() {
                None => format!("max SWR {:.2}:1, step {:.2}", self.cfg.max_swr, self.cfg.swr_step),
                Some(raw) => {
                    let usage = || format!("usage: {cmd} [LIMIT | + | - | +STEP | -STEP]");
                    if let Some(sign) = raw.chars().next().filter(|c| matches!(c, '+' | '-')) {
                        let by = match &raw[1..] {
                            "" => Ok(self.cfg.swr_step),
                            n => parse_swr_step(n),
                        };
                        match by {
                            Ok(n) => self.adjust_max_swr(if sign == '-' { -n } else { n }),
                            Err(e) => e,
                        }
                    } else {
                        match raw.parse::<f32>() {
                            Ok(x) if x == 0.0 || (x.is_finite() && x >= 1.0) => self.set_max_swr(x),
                            _ => usage(),
                        }
                    }
                }
            },
            "temp" | "max-temp" => match args.first().map(|a| a.to_ascii_lowercase()) {
                None => {
                    let read = |v: Option<f32>, unit: &str| {
                        v.map_or_else(|| "not reported".to_string(), |v| format!("{v:.1}{unit}"))
                    };
                    let limit = match self.cfg.max_pa_temp {
                        m if m > 0.0 => format!("{m:.0}°C"),
                        _ => "off".to_string(),
                    };
                    format!(
                        "PA {}, supply {}, temp limit {limit}",
                        read(self.radio_state.pa_temp_c, "°C"),
                        read(self.radio_state.supply_volts, "V")
                    )
                }
                Some(a) => match if a == "off" { Ok(0.0) } else { a.parse::<f32>() } {
                    Ok(c) if c == 0.0 => {
                        self.cfg.max_pa_temp = 0.0;
                        "PA temperature limit: OFF — :save to persist".into()
                    }
                    Ok(c) if (30.0..=120.0).contains(&c) => {
                        self.cfg.max_pa_temp = c;
                        format!("PA temperature limit {c:.0}°C — :save to persist")
                    }
                    _ => format!("usage: {cmd} <30..120 °C> | off"),
                },
            },
            "swr-step" => match args.first().map(|a| parse_swr_step(a)) {
                None => format!("SWR step {:.2}", self.cfg.swr_step),
                Some(Ok(n)) => {
                    self.cfg.swr_step = n;
                    format!("SWR step {n:.2} (:save to persist)")
                }
                Some(Err(e)) => e,
            },
            "safety" => match args.first().map(|a| a.to_ascii_lowercase()).as_deref() {
                Some("reset" | "clear") => match self.tx_lockout.take() {
                    Some(r) => {
                        self.log(format!("SAFETY: lockout cleared (was: {r})"));
                        "TX lockout cleared".into()
                    }
                    None => "no TX lockout active".into(),
                },
                _ => format!(
                    "safety: max {:.1}W, max SWR {:.2}:1, max PA {:.0}°C (0 = off), lockout: {}",
                    self.cfg.max_tx_watts,
                    self.cfg.max_swr,
                    self.cfg.max_pa_temp,
                    self.tx_lockout.as_deref().unwrap_or("none")
                ),
            },
            "hide-logged" | "hide-worked" => {
                match args.first().map(|a| a.to_ascii_lowercase()).as_deref() {
                    Some("on" | "1" | "true") => self.queue.hide_logged = true,
                    Some("off" | "0" | "false") => self.queue.hide_logged = false,
                    None => self.queue.hide_logged = !self.queue.hide_logged,
                    Some(_) => return format!("usage: {cmd} [on|off]"),
                }
                format!("hide logged CQs: {}", if self.queue.hide_logged { "ON" } else { "OFF" })
            }
            "cq-ttl" => match args.first().and_then(|s| s.parse::<u64>().ok()) {
                Some(n) => {
                    self.queue.cq_ttl_s = n;
                    format!("cq-ttl {n}s")
                }
                None => "usage: cq-ttl <S>".into(),
            },
            "tx-gain" => match args.first().and_then(|s| s.parse::<f32>().ok()) {
                Some(g) if (0.05..=1.0).contains(&g) => {
                    self.tx_gain = g;
                    format!("tx-gain {g:.2}")
                }
                _ => "usage: tx-gain <0.05..1.0>".into(),
            },
            "power" | "drive" | "pwr" => match args.first() {
                None => {
                    let drv = self
                        .radio_state
                        .tx_drive_pct
                        .map(|p| format!("{p}%"))
                        .unwrap_or_else(|| "unknown".into());
                    let out = self
                        .radio_state
                        .tx_power_w
                        .map(|w| format!("{w:.1}W"))
                        .unwrap_or_else(|| "--".into());
                    let swr = self
                        .radio_state
                        .tx_swr
                        .map(|s| format!("{s:.2}:1"))
                        .unwrap_or_else(|| "--".into());
                    format!("power drive={drv} out={out} swr={swr}")
                }
                Some(raw) => {
                    let clean = raw.trim_end_matches('%');
                    let usage = || format!("usage: {cmd} [0..100 | + | - | +N | -N]");
                    // A leading sign means a change from the current drive.
                    if let Some(sign) = clean.chars().next().filter(|c| matches!(c, '+' | '-')) {
                        let by = match &clean[1..] {
                            "" => Some(self.cfg.power_step),
                            n => n.parse::<u8>().ok().filter(|n| *n <= 100),
                        };
                        match by {
                            Some(n) => {
                                let n = i16::from(n);
                                self.adjust_radio_power(if sign == '-' { -n } else { n });
                                self.status_msg.clone().unwrap_or_default()
                            }
                            None => usage(),
                        }
                    } else {
                        match clean.parse::<u8>() {
                            Ok(p) if p <= 100 => {
                                self.set_radio_power(p);
                                format!("radio power {p}%")
                            }
                            _ => usage(),
                        }
                    }
                }
            },
            "power-step" => match args.first().map(|a| a.trim_end_matches('%').parse::<u8>()) {
                None => format!("power step {}%", self.cfg.power_step),
                Some(Ok(n)) if (1..=50).contains(&n) => {
                    self.cfg.power_step = n;
                    format!("power step {n}% (:save to persist)")
                }
                Some(_) => format!("usage: {cmd} <1..50>"),
            },
            "qrz-key" | "qrz-api-key" | "qrz" => match args.first() {
                None => match self
                    .cfg
                    .qrz_api_key
                    .as_deref()
                    .map(str::trim)
                    .filter(|k| !k.is_empty())
                {
                    Some(k) => format!("QRZ API key: {} (auto-upload ON)", mask_api_key(k)),
                    None => "QRZ API key: not set (use :qrz-key <KEY>)".into(),
                },
                Some(&"clear" | &"off" | &"none") => {
                    self.cfg.qrz_api_key = None;
                    "QRZ API key cleared (auto-upload OFF)".into()
                }
                Some(raw) => {
                    let key = raw.trim().to_string();
                    let masked = mask_api_key(&key);
                    self.cfg.qrz_api_key = Some(key);
                    format!("QRZ API key set ({masked}) — run :save to persist")
                }
            },
            "units" | "distance" => match args.first().map(|a| a.to_ascii_lowercase()).as_deref() {
                None => self.set_units(self.cfg.units.other()),
                Some("metric" | "km") => self.set_units(Units::Metric),
                Some("imperial" | "mi" | "miles") => self.set_units(Units::Imperial),
                Some(_) => format!("usage: {cmd} [metric|imperial]"),
            },
            "log" | "logbook" => match args.first().map(|a| a.to_ascii_lowercase()).as_deref() {
                None => {
                    self.open_logbook();
                    "logbook".into()
                }
                Some("new" | "rotate") => {
                    let name = if args.len() > 1 {
                        args[1..].join(" ")
                    } else {
                        crate::logbook::new_log_name(&self.cfg.adif)
                    };
                    self.new_log(&name).unwrap_or_else(|e| format!("failed: {e}"))
                }
                Some("rename") => {
                    let name = if args.len() > 1 {
                        args[1..].join(" ")
                    } else {
                        crate::logbook::dated_name(&self.cfg.adif)
                    };
                    let active = self.cfg.adif.clone();
                    self.rename_log(&active, &name).unwrap_or_else(|e| format!("failed: {e}"))
                }
                Some(_) => format!("usage: {cmd} [new [NAME] | rename [NAME]]"),
            },
            "psk" | "pskreporter" | "psk-reporter" => {
                match args.first().map(|a| a.to_ascii_lowercase()).as_deref() {
                    Some("on" | "1" | "true") => self.cfg.psk_reporter = true,
                    Some("off" | "0" | "false") => self.cfg.psk_reporter = false,
                    None => {}
                    Some(_) => return format!("usage: {cmd} [on|off]"),
                }
                if self.cfg.psk_reporter {
                    self.psk.set_station(self.cfg.normalized_call(), self.cfg.normalized_grid());
                    "PSK Reporter ON — heard stations sent every ~2 min (:save to persist)".into()
                } else {
                    "PSK Reporter OFF".into()
                }
            }
            "heard" | "heard-me" | "heardme" => match args.first().map(|a| a.to_ascii_lowercase()).as_deref() {
                Some("on" | "1" | "true") => {
                    if self.heard_client.is_none() {
                        self.toggle_heard()
                    } else {
                        "Heard Me already ON".into()
                    }
                }
                Some("off" | "0" | "false") => {
                    if self.heard_client.is_some() {
                        self.toggle_heard()
                    } else {
                        "Heard Me already OFF".into()
                    }
                }
                Some("clear") => format!("Heard Me cleared ({})", self.heard.clear()),
                None => format!(
                    "Heard Me {}: {} stations{}",
                    if self.heard_client.is_some() { "ON" } else { "OFF" },
                    self.heard.len(),
                    if self.heard_status.is_empty() { String::new() } else { format!(" ({})", self.heard_status) }
                ),
                _ => "usage: heard [on|off|clear]".into(),
            },
            "save" => match self.save_user_settings() {
                Ok(p) => format!("saved settings to {}", p.display()),
                Err(e) => format!("save failed: {e}"),
            },
            "quit" | "exit" => {
                self.quit();
                "bye".into()
            }
            other => format!("unknown command '{other}' (press ? for help)"),
        }
    }

    // ------------------------------------------------------------- snapshot

    pub fn snapshot(&self) -> UiSnapshot {
        let q = &self.qso;
        UiSnapshot {
            my_call: self.cfg.normalized_call(),
            my_grid: self.cfg.normalized_grid(),
            digital_mode: self.mode,
            radio: self.radio_state.clone(),
            clock: SlotClock::now(self.mode),
            rx_rms_db: self.dsp.rx_rms_db,
            waterfall: self.dsp.waterfall.iter().cloned().collect(),
            spectrum: self.dsp.spectrum.clone(),
            dx_call: q.dx_call.clone(),
            dx_grid: q.dx_grid.clone(),
            rst_sent: q.rst_sent,
            rst_rcvd: q.rst_rcvd,
            stage: q.stage,
            active_tx: q.active_tx,
            tx_messages: q.tx_messages.clone(),
            tx_enabled: q.tx_enabled,
            tx_even: q.tx_even,
            tx_freq_hz: q.tx_freq_hz,
            rx_freq_hz: q.rx_freq_hz,
            recommended_tx_freq_hz: self.recommended_tx_freq_hz(),
            hold_tx_freq: q.hold_tx_freq,
            run: self.run.is_some(),
            run_status: self.run_status(),
            collapsed: self.collapsed,
            am_order: self.am.order.name(),
            auto_seq: q.auto_seq,
            tx_gain: self.tx_gain,
            qso_step_attempts: q.step_attempts,
            armed: self.queue.armed,
            hunt: self.queue.hunt,
            active_queue_call: self.queue.active_call.clone(),
            active_tx_turns: self.queue.active_tx_turns,
            tx_turn_limit: self.queue.tx_turn_limit,
            silence_timeout_s: self.queue.silence_timeout_s,
            queue_entries: self.queue_rows(),
            single_band: self.single_band,
            queue_hidden: self.queue.flat_entries().len() - self.queue_rows().len(),
            levers: self.queue.levers.iter().map(|(k, v)| (k.clone(), *v)).collect(),
            recent_cqs: self.queue.sorted_recent_cqs(Instant::now()),
            decodes: if self.cfg.invert_band_activity {
                self.decodes.clone()
            } else {
                self.decodes.iter().rev().cloned().collect()
            },
            event_log: self.event_log.clone(),
            focused: self.focused,
            decode_sel: self.decode_sel,
            queue_sel: self.queue_sel,
            logged_banner: self.logged.as_ref().and_then(|(t, b)| {
                let age_ms = t.elapsed().as_millis() as u64;
                (age_ms < LOGGED_BANNER_MS).then(|| LoggedBanner { age_ms, ..b.clone() })
            }),
            max_tx_watts: self.cfg.max_tx_watts,
            max_swr: self.cfg.max_swr,
            max_pa_temp: self.cfg.max_pa_temp,
            tx_lockout: self.tx_lockout.clone(),
            idle_alert_s: self.idle_alert(),
            safety_alert: if self.safety_popup_visible() {
                Some(crate::view::SafetyAlert {
                    reason: self.tx_lockout.clone().unwrap_or_default(),
                    age_ms: self.safety_alert_at.map_or(0, |t| t.elapsed().as_millis() as u64),
                })
            } else {
                None
            },
            session_secs: self.started.elapsed().as_secs(),
            session_qsos: self.session_counts().0,
            session_band_qsos: self.session_counts().1,
            log_total: self.log_total,
            queue_sort: self.queue.sort,
            queue_sort_then: self.queue.then,
            queue_max_calls: self.queue.max_calls,
            queue_expire_s: self.queue.expire_s,
            hide_logged: self.queue.hide_logged,
            show_helpers: self.show_helpers,
            answering: {
                let now = Instant::now();
                self.am
                    .entries
                    .iter()
                    .map(|e| crate::view::AmRow {
                        call: e.call.clone(),
                        grid: e.grid.clone().unwrap_or_default(),
                        snr: e.snr,
                        count: e.count,
                        age_s: now.saturating_duration_since(e.last_heard).as_secs(),
                        kind: e.kind(),
                        worked: self.queue.was_worked_today(&e.call, self.cur_band()),
                        tried: e.tried,
                    })
                    .collect()
            },
            am_sel: self.am_sel,
            am_enabled: !self.am.disabled,
            view_mode: self.view_mode,
            cq_ttl_s: self.queue.cq_ttl_s,
            units: self.cfg.units,
            queue_wanted: if self.queue.uses_sort(QueueSort::Wanted) {
                self.queue_rows().iter().map(|(k, e)| self.queue.wanted_tag(k, e)).collect()
            } else {
                Vec::new()
            },
            queue_dist_km: self.queue_rows()
                .iter()
                .map(|(_, e)| self.queue.entry_distance_km(e))
                .collect(),
            cq_sel: self.cq_sel,
            tx_sel: self.tx_sel,
            modal: self.modal.clone(),
            logbook: self.logbook.clone(),
            heard: matches!(self.modal, ModalState::HeardMe { .. }).then(|| self.heard_view()),
            status_msg: self.status_msg.clone(),
        }
    }

    /// Snapshot live runtime settings and save to the active config JSON file.
    pub fn save_user_settings(&mut self) -> std::io::Result<std::path::PathBuf> {
        let mut s = UserSettings::from_config(&self.cfg);
        s.power = self.radio_state.tx_drive_pct.or(self.cfg.power);
        s.tx_gain = self.tx_gain;
        s.tx_freq = self.qso.tx_freq_hz;
        if self.run.is_some() {
            s.run_freq = Some(self.qso.tx_freq_hz);
        }
        s.rx_freq = self.qso.rx_freq_hz;
        s.mode = match self.mode {
            Mode::Ft8 => DigitalModeArg::Ft8,
            Mode::Ft4 => DigitalModeArg::Ft4,
        };
        let b = self.cur_band();
        if b != "ANY" {
            s.band = Some(b.to_string());
        }
        s.tx_turns = self.queue.tx_turn_limit;
        s.silence_timeout = self.queue.silence_timeout_s;
        s.cq_ttl = self.queue.cq_ttl_s;
        s.hide_logged = self.queue.hide_logged;
        s.lever_unqueued = self.queue.lever_unqueued;
        s.awards = Award::list_name(&self.queue.awards);
        s.hide_helpers = !self.show_helpers;
        s.collapsed = self.collapsed.list();
        s.no_answering_machine = self.am.disabled;
        s.single_band = self.single_band;
        s.queue_sort = self.queue.sort_name();
        s.heard_me = self.heard_client.is_some();
        s.view = self.view_mode.label().into();
        s.queue_mode = if self.queue.hunt { "hunt" } else { "pounce" }.into();
        s.queue_max_calls = self.queue.max_calls;
        s.queue_expire = self.queue.expire_s;
        s.arm = self.queue.armed;

        let path = resolve_config_path(self.cfg.config.as_deref());
        s.save(&path)?;
        Ok(path)
    }

    /// Persist state and stop the radio worker cleanly.
    pub fn shutdown(mut self) {
        self.halt_tx_now();
        self.save_state();
        // Auto-retain updated preferences if a config file already exists
        if let Some(ref p) = self.cfg.config {
            if p.exists() && !self.keep_config_on_exit {
                let _ = self.save_user_settings();
            }
        }
        self.radio.shutdown();
    }
}

#[cfg(test)]
mod safety_tests {
    use super::*;
    use clap::Parser;
    use std::time::Duration;
    use crate::dsp::DecodeBatch;
    use tempfile::TempDir;

    fn app(dir: &TempDir, extra: &[&str]) -> App {
        app_as(dir, "N0CALL", extra)
    }

    fn app_as(dir: &TempDir, call: &str, extra: &[&str]) -> App {
        let state = dir.path().join("state.json");
        let adif = dir.path().join("log.adi");
        let mut args = vec![
            "f8nt", "--radio", "sim", "--call", call, "--grid", "FN31",
            "--state-file", state.to_str().unwrap(), "--adif", adif.to_str().unwrap(),
        ];
        args.extend_from_slice(extra);
        let mut a = App::new(Config::parse_from(args));
        a.radio_state.connected = true;
        a
    }

    /// Swap in a radio that only records what it is told.
    fn record_commands(a: &mut App) -> crossbeam_channel::Receiver<RadioCommand> {
        let (cmd_tx, cmd_rx) = crossbeam_channel::unbounded();
        let (_, evt_rx) = crossbeam_channel::unbounded();
        std::mem::replace(&mut a.radio, RadioHandle::new(cmd_tx, evt_rx, std::thread::spawn(|| {})))
            .shutdown();
        cmd_rx
    }

    fn press(a: &mut App, code: KeyCode) {
        a.handle_key(KeyEvent::new(code, KeyModifiers::NONE));
    }

    fn qso(call: &str) -> AdifRecord {
        AdifRecord {
            my_sig: String::new(),
            my_sig_info: String::new(),
            operator: String::new(),
            extra: Vec::new(),
            call: call.into(),
            grid: "EM28".into(),
            mode: "FT8".into(),
            band: "40M".into(),
            freq_mhz: "7.074000".into(),
            rst_sent: "-10".into(),
            rst_rcvd: "-12".into(),
            qso_date: "20261224".into(),
            time_on: "172000".into(),
            time_off: "172100".into(),
            station_callsign: "N0CALL".into(),
            my_gridsquare: "FN31".into(),
            comment: "F8nt".into(),
        }
    }

    fn directed(a: &mut App, from: &str, payload: DirectedPayload) {
        let batch = DecodeBatch {
            utc_sec: 0,
            dial_freq_hz: a.radio_state.dial_freq_hz,
            mode: a.mode,
            is_even: !a.qso.tx_even,
            decodes: Vec::new(),
        };
        a.handle_directed_to_me(from, &payload, -5, 900.0, &batch, Instant::now());
    }

    /// The message for the current step has gone out.
    fn sent(a: &mut App) {
        a.tx_in_progress = true;
        a.tx_sent = Some((a.qso.active_tx, a.qso.dx_call.clone(), a.qso.rst_sent));
        a.on_tx_finished();
    }

    #[test]
    fn a_pileup_gets_a_cq_at_intervals_and_newcomers_join_the_line() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = app(&dir, &[]);
        a.apply_command("run");
        a.apply_command("cq-every 1 0");
        a.apply_command("am order first");
        assert_eq!(a.qso.stage, QsoStage::CallingCq);
        // The first caller is worked while a second one waits.
        directed(&mut a, "K1AAA", DirectedPayload::Grid("EM28".into()));
        assert_eq!(a.qso.dx_call, "K1AAA");
        directed(&mut a, "K2BBB", DirectedPayload::Grid("EM29".into()));
        assert_eq!(a.am.len(), 1);
        a.record_logged_qso(qso("K1AAA"));
        a.qso.clear_dx();
        a.qso.tx_enabled = false;

        a.try_queue_pick();
        assert_eq!(a.qso.stage, QsoStage::CallingCq, "CQ before the waiting caller");
        assert!(a.run_status().contains("CQ next"));
        sent(&mut a);
        assert_eq!(a.qso.stage, QsoStage::CallingCq, "still listening");
        directed(&mut a, "K3CCC", DirectedPayload::Grid("EM30".into()));
        assert_eq!((a.am.len(), a.qso.dx_call.as_str()), (2, ""));

        let batch = DecodeBatch {
            utc_sec: 0,
            dial_freq_hz: a.radio_state.dial_freq_hz,
            mode: a.mode,
            is_even: !a.qso.tx_even,
            decodes: Vec::new(),
        };
        a.process_batch(batch);
        assert_eq!(a.qso.dx_call, "K2BBB", "the longest waiting goes first");
        assert_eq!(a.apply_command("cq-every off"), "interval CQ off (:save to keep)");
        assert!(!a.run_status().contains("CQ "));
    }

    #[test]
    fn a_station_calling_again_is_answered_without_a_second_log_entry() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = app(&dir, &[]);
        let log = a.cfg.adif.clone();
        let records = || std::fs::read_to_string(&log).unwrap().matches("<EOR>").count();
        let mut done = qso("K1ABC");
        done.band = a.cur_band().to_string();
        a.record_logged_qso(done);

        // Busy with someone else: K1ABC is parked, K9OLD (worked long ago) is not.
        a.queue.mark_worked("K9OLD", a.cur_band(), None);
        directed(&mut a, "W2XYZ", DirectedPayload::Grid("EM28".into()));
        directed(&mut a, "K1ABC", DirectedPayload::Grid("FN42".into()));
        directed(&mut a, "K9OLD", DirectedPayload::Grid("EN50".into()));
        assert_eq!(a.am.len(), 1);
        assert_eq!(a.am.entries[0].kind(), "Again");

        a.qso.clear_dx();
        a.qso.tx_enabled = false;
        a.queue.clear_active();
        assert!(a.try_answering_machine());
        assert_eq!(a.qso.dx_call, "K1ABC");
        sent(&mut a);
        directed(&mut a, "K1ABC", DirectedPayload::RReport(-12));
        sent(&mut a);
        assert_eq!(records(), 1);
    }

    #[test]
    fn right_arrow_in_run_mode_adds_to_the_answering_machine_and_marks_b4() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = app(&dir, &[]);
        a.apply_command("run");
        a.queue.mark_worked("K1ABC", a.cur_band(), None);
        a.decodes.push(DecodeRow {
            utc_hhmmss: "120000".into(),
            snr_db: -9,
            dt_s: 0.0,
            freq_hz: 900.0,
            message: "CQ K1ABC FN42".into(),
            kind: DecodeKind::WorkedBefore,
            is_even: !a.qso.tx_even,
            call: Some("K1ABC".into()),
            grid: Some("FN42".into()),
        });
        a.focused = Pane::BandActivity;
        a.jump_selection(true);
        // Keep them waiting so the row can be seen.
        a.operator_halt = true;
        press(&mut a, KeyCode::Right);
        let rows = a.snapshot().answering;
        assert_eq!((rows.len(), rows[0].call.as_str(), rows[0].worked), (1, "K1ABC", true));
        press(&mut a, KeyCode::Right);
        assert_eq!(a.am.len(), 1);

        a.operator_halt = false;
        assert!(a.try_answering_machine());
        assert_eq!(a.qso.dx_call, "K1ABC");
        assert!(a.qso.logged_current_dx, "no second log entry");
    }

    #[test]
    fn the_manual_opens_from_a_key_help_or_command_and_can_still_halt() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = app(&dir, &[]);
        press(&mut a, KeyCode::Char('i'));
        assert!(matches!(a.modal, ModalState::Manual(_)));
        a.qso.tx_enabled = true;
        press(&mut a, KeyCode::Char('H'));
        assert!(!a.qso.tx_enabled && matches!(a.modal, ModalState::Manual(_)));
        press(&mut a, KeyCode::Char('q'));
        assert_eq!(a.modal, ModalState::None);
        press(&mut a, KeyCode::Char('?'));
        press(&mut a, KeyCode::Enter);
        assert!(matches!(a.modal, ModalState::Manual(_)));
        press(&mut a, KeyCode::Esc);
        a.apply_command("manual lever");
        assert!(matches!(&a.modal, ModalState::Manual(v) if v.page.is_some() && v.query == "lever"));
    }

    #[test]
    fn a_highlight_that_ages_out_returns_band_activity_to_the_newest() {
        for invert in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let mut a = app(&dir, &[]);
            a.cfg.invert_band_activity = invert;
            let row = DecodeRow {
                utc_hhmmss: "120000".into(),
                snr_db: -9,
                dt_s: 0.0,
                freq_hz: 900.0,
                message: "CQ K1ABC FN42".into(),
                kind: DecodeKind::Cq,
                is_even: true,
                call: None,
                grid: None,
            };
            let add = |a: &mut App, n: usize| {
                let follow = a.is_at_newest_decode();
                a.decodes.extend(std::iter::repeat_n(row.clone(), n));
                a.trim_decodes(follow, n);
            };
            add(&mut a, MAX_DECODES);
            // Highlight a line a little way back: the view holds on it.
            a.decode_sel = if invert { MAX_DECODES - 11 } else { 10 };
            add(&mut a, 5);
            assert!(!a.is_at_newest_decode(), "invert={invert}");
            add(&mut a, MAX_DECODES);
            assert!(a.is_at_newest_decode(), "invert={invert} sel={}", a.decode_sel);

            // Held while the operator is on the pane, released by time or by leaving.
            let back = if invert { MAX_DECODES - 11 } else { 10 };
            a.focused = Pane::BandActivity;
            (a.decode_sel, a.last_key) = (back, Instant::now());
            a.release_band_hold();
            assert_eq!(a.decode_sel, back);
            a.last_key = Instant::now().checked_sub(Duration::from_secs(61)).unwrap();
            a.release_band_hold();
            assert!(a.is_at_newest_decode(), "after a minute, invert={invert}");
            (a.decode_sel, a.last_key) = (back, Instant::now());
            press(&mut a, KeyCode::Tab);
            a.tick();
            assert!(a.is_at_newest_decode(), "after leaving, invert={invert}");
        }
    }

    #[test]
    fn a_brief_power_spike_is_logged_but_not_cut() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = app(&dir, &["--max-tx-watts", "35"]);
        let ago = |ms| Instant::now().checked_sub(Duration::from_millis(ms));
        let key = |a: &mut App, w: f32| {
            a.tx_in_progress = true;
            a.qso.tx_enabled = true;
            a.radio_state.tx_drive_pct.get_or_insert(45);
            a.radio_state.tx_power_w = Some(w);
            a.tx_active_since = ago(2000);
            a.check_tx_safety();
        };
        key(&mut a, 36.3);
        assert_eq!((a.safety_backoffs, a.over_power.is_some()), (0, true));
        key(&mut a, 28.0);
        assert_eq!((a.safety_backoffs, a.over_power.is_some()), (0, false));

        // Held for a second: cut.
        key(&mut a, 36.3);
        a.over_power = ago(1100).map(|t| (t, 36.3));
        key(&mut a, 36.0);
        assert_eq!(a.safety_backoffs, 1);

        // The radio is still settling from that change, so the same reading waits.
        key(&mut a, 36.0);
        a.over_power = ago(1100).map(|t| (t, 36.0));
        key(&mut a, 36.0);
        assert_eq!(a.safety_backoffs, 1);
        // Far over is cut at once, settling or not.
        key(&mut a, 51.0);
        assert_eq!(a.safety_backoffs, 2);
    }

    #[test]
    fn a_run_timeout_pops_up_until_dismissed_or_resumed() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = app(&dir, &[]);
        a.apply_command("run");
        let idle = |a: &mut App| {
            a.last_key = Instant::now().checked_sub(Duration::from_secs(605)).unwrap();
            a.tick();
        };
        idle(&mut a);
        assert!(a.snapshot().idle_alert_s.is_some_and(|s| s >= 605));
        press(&mut a, KeyCode::Enter);
        assert!(a.snapshot().idle_alert_s.is_none() && !a.qso.tx_enabled && a.operator_halt);
        press(&mut a, KeyCode::Char('T'));
        assert!(a.qso.tx_enabled);
        idle(&mut a);
        press(&mut a, KeyCode::Char('T'));
        assert!(a.snapshot().idle_alert_s.is_none() && a.qso.tx_enabled);
        // Following the tip: the command runs on the first Enter.
        idle(&mut a);
        press(&mut a, KeyCode::Char(':'));
        "run-timeout 20".chars().for_each(|c| press(&mut a, KeyCode::Char(c)));
        press(&mut a, KeyCode::Enter);
        assert_eq!(a.cfg.run_timeout, 20);
        assert!(a.snapshot().idle_alert_s.is_none() && !a.qso.tx_enabled);
    }

    #[test]
    fn a_run_timeout_lets_the_contact_finish() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = app(&dir, &[]);
        a.apply_command("run");
        let idle = |a: &mut App| {
            a.last_key = Instant::now().checked_sub(Duration::from_secs(605)).unwrap();
            a.check_run_watchdog();
        };
        directed(&mut a, "K1AAA", DirectedPayload::Grid("EM28".into()));
        sent(&mut a);
        idle(&mut a);
        assert!(!a.operator_halt && a.qso.tx_enabled, "waits for K1AAA");
        assert!(a.run_status().contains("STOPPING"));
        // A newcomer waits on the answering machine.
        directed(&mut a, "K2BBB", DirectedPayload::Grid("EM29".into()));
        assert_eq!((a.qso.dx_call.as_str(), a.am.len()), ("K1AAA", 1));
        directed(&mut a, "K1AAA", DirectedPayload::RReport(-7));
        sent(&mut a);
        idle(&mut a);
        assert!(a.operator_halt && !a.qso.tx_enabled);
        assert!(a.snapshot().idle_alert_s.is_some());
        assert_eq!(a.am.len(), 1);
    }

    #[test]
    fn a_run_timeout_drops_the_contact_at_the_turn_limit() {
        let dir = tempfile::tempdir().unwrap();
        // With a limit it is used up; unlimited allows one send a step.
        for (turns, more_sends) in [(3, 2), (0, 0)] {
            let mut a = app(&dir, &[]);
            a.apply_command("run");
            a.qso.max_step_attempts = turns;
            let idle = |a: &mut App| {
                a.last_key = Instant::now().checked_sub(Duration::from_secs(605)).unwrap();
                a.check_run_watchdog();
            };
            directed(&mut a, "K1AAA", DirectedPayload::Grid("EM28".into()));
            sent(&mut a);
            idle(&mut a);
            assert!(!a.operator_halt, "{turns}: the reply slot is still to come");
            for _ in 0..more_sends {
                a.reply_window_closed();
                sent(&mut a);
                idle(&mut a);
                assert!(!a.operator_halt);
            }
            a.reply_window_closed();
            idle(&mut a);
            assert!(a.operator_halt && !a.qso.tx_enabled, "{turns}");
            assert_eq!(a.qso.max_step_attempts, turns);
        }
        // Unlimited and already repeating: stop at once.
        let mut a = app(&dir, &[]);
        a.apply_command("run");
        a.qso.max_step_attempts = 0;
        directed(&mut a, "K1AAA", DirectedPayload::Grid("EM28".into()));
        sent(&mut a);
        sent(&mut a);
        a.last_key = Instant::now().checked_sub(Duration::from_secs(605)).unwrap();
        a.check_run_watchdog();
        assert!(a.operator_halt && !a.qso.tx_enabled);
    }

    #[test]
    fn up_recalls_commands_up_to_the_cap_and_never_a_key() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = app(&dir, &[]);
        let run = |a: &mut App, cmd: &str| {
            press(a, KeyCode::Char(':'));
            cmd.chars().for_each(|c| press(a, KeyCode::Char(c)));
            press(a, KeyCode::Enter);
        };
        let shown = |a: &App| match &a.modal {
            ModalState::Command { input } => input.clone(),
            other => panic!("{other:?}"),
        };
        for n in 0..12 {
            run(&mut a, &format!("am max {n}"));
        }
        run(&mut a, "qrz-key SECRET-1234");
        assert_eq!(a.history.len(), 10);
        assert!(!a.history.iter().any(|c| c.contains("SECRET")));
        assert!(!a.event_log.iter().any(|l| l.contains("SECRET")), "{:?}", a.event_log);

        press(&mut a, KeyCode::Char(':'));
        press(&mut a, KeyCode::Char('x'));
        press(&mut a, KeyCode::Up);
        assert_eq!(shown(&a), "am max 11");
        press(&mut a, KeyCode::Up);
        assert_eq!(shown(&a), "am max 10");
        press(&mut a, KeyCode::Down);
        press(&mut a, KeyCode::Down);
        assert_eq!(shown(&a), "x");
        (0..20).for_each(|_| press(&mut a, KeyCode::Up));
        assert_eq!(shown(&a), "am max 2");
        press(&mut a, KeyCode::Esc);

        run(&mut a, "cmd-history 3");
        assert_eq!(a.history, ["am max 10", "am max 11", "cmd-history 3"]);
    }

    #[test]
    fn an_earlier_activation_can_be_continued() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = app_as(&dir, "N0TRG", &[]);
        let home = std::path::absolute(&a.cfg.adif).unwrap();
        // One from an empty home log (left beside it), one archived from a used one.
        a.apply_command("activate US-1111");
        a.record_logged_qso(qso("K1ABC"));
        a.apply_command("activate off");
        a.record_logged_qso(qso("K9HOME"));
        a.apply_command("activate event W1AW W1AW/0KS");
        a.record_logged_qso(qso("K2DEF"));
        a.apply_command("activate off");

        a.apply_command("act");
        let ModalState::Activate(form) = a.modal.clone() else { panic!("no form") };
        assert!(form.picking);
        let labels: Vec<&str> = form.past.iter().map(|p| p.label.as_str()).collect();
        assert_eq!(labels.len(), 2, "{labels:?}");
        assert!(labels.iter().any(|l| l.ends_with("W1AW W1AW/0KS (1 QSOs)")), "{labels:?}");
        for (w, h) in [(48, 22), (120, 32)] {
            let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, h)).unwrap();
            t.draw(|f| crate::ui::render(f, &a.snapshot())).unwrap();
            let screen: String = t.backend().buffer().content.iter().map(|c| c.symbol()).collect();
            assert!(screen.contains("New activation") && screen.contains("US-1111 (1 QSOs)"), "{w}x{h}");
        }

        for park in ["US-1111", "W1AW"] {
            a.apply_command("act");
            let ModalState::Activate(form) = a.modal.clone() else { panic!("no form") };
            let at = form.past.iter().position(|p| p.name == park).unwrap();
            for _ in 0..=at {
                press(&mut a, KeyCode::Down);
            }
            press(&mut a, KeyCode::Enter);
            press(&mut a, KeyCode::Enter);
            assert_eq!(a.modal, ModalState::None, "{:?}", a.status_msg);
            assert_eq!(a.activation_name().map(|n| n.1).as_deref(), Some(park));
            let worked = if park == "W1AW" { "K2DEF" } else { "K1ABC" };
            assert!(std::fs::read_to_string(&a.cfg.adif).unwrap().contains(worked));
            assert!(a.queue.was_worked_today(worked, "20M") || qso(worked).qso_date != chrono::Utc::now().format("%Y%m%d").to_string());
            a.apply_command("activate off");
            assert_eq!(a.cfg.adif, home);
            assert!(std::fs::read_to_string(&home).unwrap().contains("K9HOME"), "home log intact after {park}");
        }
        assert_eq!(crate::logbook::activations(&home).len(), 2);
    }

    #[test]
    fn event_contacts_are_not_uploaded_unless_asked() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = app_as(&dir, "W1AW", &["--qrz-api-key", "TEST-KEY-1234"]);
        a.apply_command("activate event FIELDDAY");
        let pending = pending_path(&a.cfg.adif);
        let queued = || std::fs::read_to_string(&pending).unwrap_or_default();
        a.record_logged_qso(qso("K1ABC"));
        assert!(!queued().contains("K1ABC"), "{}", queued());
        assert!(a.apply_command("event-upload on").contains("upload to QRZ"));
        a.record_logged_qso(qso("K2DEF"));
        assert!(queued().contains("K2DEF") && !queued().contains("K1ABC"), "{}", queued());
    }

    #[test]
    fn the_act_form_starts_an_activation_and_fills_the_log() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        let mut a = app_as(&dir, "N0TRG", &["--config", config.to_str().unwrap()]);
        fn type_in(a: &mut App, text: &str) {
            for c in text.chars() {
                press(a, KeyCode::Char(c));
            }
            press(a, KeyCode::Tab);
        }
        press(&mut a, KeyCode::Char(':'));
        type_in(&mut a, "act");
        press(&mut a, KeyCode::Enter);
        let ModalState::Activate(form) = a.modal.clone() else { panic!("no form: {:?}", a.modal) };
        assert_eq!((form.field, form.grid.as_str()), (1, "FN31"));

        press(&mut a, KeyCode::BackTab);
        press(&mut a, KeyCode::Char(' '));
        press(&mut a, KeyCode::Tab);
        type_in(&mut a, "W1AW");
        type_in(&mut a, "W1AW/0KS");
        for _ in 0..4 {
            press(&mut a, KeyCode::Backspace);
        }
        type_in(&mut a, "em28");
        type_in(&mut a, "ks");
        type_in(&mut a, "Johnson");
        type_in(&mut a, "FT-710");
        type_in(&mut a, "EFHW 40m");
        for (w, h) in [(48, 22), (50, 40), (120, 32)] {
            let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, h)).unwrap();
            t.draw(|f| crate::ui::render(f, &a.snapshot())).unwrap();
            let screen: String = t.backend().buffer().content.iter().map(|c| c.symbol()).collect();
            for text in ["Start activation", "Event call", "Antenna", "Enter:Start"] {
                assert!(screen.contains(text), "{text} at {w}x{h}");
            }
        }
        press(&mut a, KeyCode::Enter);
        assert_eq!(a.modal, ModalState::None, "{:?}", a.status_msg);
        assert_eq!((a.cfg.normalized_call().as_str(), a.qso.my_grid.as_str()), ("W1AW/0KS", "EM28"));
        let saved = UserSettings::load(&config).unwrap();
        assert_eq!((saved.grid.as_str(), saved.my_cnty.as_str(), saved.home_grid.as_deref()), ("EM28", "KS,Johnson", Some("FN31")));

        a.radio_state.tx_drive_pct = Some(25);
        a.last_tx_watts = 24.6;
        let mut rec = qso("K1ABC");
        rec.comment = "Sent: -07 Rcvd: -12 | F8NT".into();
        a.record_logged_qso(rec);
        let text = std::fs::read_to_string(&a.cfg.adif).unwrap();
        for part in ["| PWR 25W 25% | OP N0TRG | GRID EM28", "<TX_PWR:2>25", "<MY_STATE:2>KS", "<MY_CNTY:10>KS,Johnson", "<MY_RIG:6>FT-710", "<MY_ANTENNA:8>EFHW 40m"] {
            assert!(text.contains(part), "{part} in {text}");
        }

        // Ending it brings the home grid back, and home contacts carry no site details.
        a.apply_command("activate off");
        assert_eq!((a.qso.my_grid.as_str(), a.cfg.home_grid.clone()), ("FN31", None));
        assert_eq!(UserSettings::load(&config).unwrap().grid, "FN31");
        a.record_logged_qso(qso("K2DEF"));
        let home = std::fs::read_to_string(&a.cfg.adif).unwrap();
        assert!(home.contains("<TX_PWR:2>25") && !home.contains("MY_STATE"), "{home}");
    }

    #[test]
    fn panes_collapse_to_a_bar_and_stay_safe() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        let mut a = app(&dir, &["--config", config.to_str().unwrap()]);
        let draw = |a: &App, w, h| {
            let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, h)).unwrap();
            t.draw(|f| crate::ui::render(f, &a.snapshot())).unwrap();
            t.backend().buffer().content.iter().map(|c| c.symbol()).collect::<String>()
        };
        a.queue.add("W1AW", "", QueueKey::any());
        a.focused = Pane::Queue;
        press(&mut a, KeyCode::Char('z'));
        for (w, h) in [(50, 40), (48, 22), (120, 32), (80, 24)] {
            let screen = draw(&a, w, h);
            assert!(screen.contains("▸ Call Queue (") && screen.contains("Recent CQs (0)"), "{w}x{h}");
        }
        // Nothing unseen can be changed.
        press(&mut a, KeyCode::Char('x'));
        press(&mut a, KeyCode::Char('X'));
        press(&mut a, KeyCode::Char('X'));
        assert_eq!(a.queue_rows().len(), 1);
        press(&mut a, KeyCode::Enter);
        assert!(!a.collapsed.has("queue"));

        // Everything collapsed still draws, and is remembered.
        for name in SECTIONS {
            a.apply_command(&format!("collapse {name}"));
        }
        for (w, h) in [(50, 40), (120, 32)] {
            let screen = draw(&a, w, h);
            for bar in ["▸ Band Activity", "▸ Call Queue", "▸ Recent CQs", "▸ QSO ---", "▸ Event Log"] {
                assert!(screen.contains(bar), "{bar} at {w}x{h}");
            }
        }
        a.save_user_settings().unwrap();
        assert_eq!(UserSettings::load(&config).unwrap().collapsed, "activity,queue,answering,cqs,tx,waterfall,log");
        press(&mut a, KeyCode::Char('Z'));
        assert!(a.collapsed.is_empty());
    }

    #[test]
    fn a_stroke_call_event_completes_a_contact() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = app_as(&dir, "N0TRG", &[]);
        let reply = a.apply_command("activate event W1AW W1AW/0KS");
        assert!(reply.starts_with("activating W1AW as W1AW/0KS"), "{reply}");
        assert_eq!(a.cfg.normalized_call(), "W1AW/0KS");
        a.apply_command("run");
        assert_eq!(a.qso.current_tx_message(), "CQ W1AW/0KS");
        assert!(a.id_due().is_none(), "no hourly ID: it is not a 1x1 call");

        directed(&mut a, "K1ABC", DirectedPayload::Other(String::new()));
        assert_eq!((a.qso.dx_call.as_str(), a.qso.active_tx), ("K1ABC", TxSlot::Tx2));
        sent(&mut a);
        directed(&mut a, "K1ABC", DirectedPayload::RReport(-8));
        sent(&mut a);
        assert_eq!(a.session_counts().0, 1);
        let text = std::fs::read_to_string(&a.cfg.adif).unwrap();
        assert!(text.contains("<STATION_CALLSIGN:8>W1AW/0KS") && text.contains("<OPERATOR:5>N0TRG"), "{text}");
        assert!(text.contains("| OP N0TRG | GRID FN31"), "{text}");
    }

    #[test]
    fn stroke_call_messages_go_out_in_full_and_replies_resolve() {
        use ft8_queue_engine::{encode_message as encode, Session};
        let heard = |s: &mut Session, msg: &str, t: u32| {
            let audio = encode(msg, 1500.0, 12_000, Mode::Ft8).unwrap();
            let got: Vec<String> = s.decode_window(&audio, 12_000, t).into_iter().map(|d| d.message).collect();
            got.join(" | ")
        };
        // A station that knows nothing about us reads our CQ, and then the rest.
        let mut other = Session::new(None, 1);
        assert_eq!(heard(&mut other, "CQ W1AW/0KS", 0), "CQ W1AW/0KS");
        assert_eq!(heard(&mut other, "K1ABC W1AW/0KS -05", 15), "K1ABC <W1AW/0KS> -05");
        for (t, end) in [(30, "RR73"), (45, "73")] {
            let got = heard(&mut other, &format!("K1ABC W1AW/0KS {end}"), t);
            assert!(got.ends_with(&format!("W1AW/0KS {end}")), "{got}");
        }
        // Our own decoder reads a caller who sends our call as a hash.
        let mut ours = Session::new(Some("W1AW/0KS"), 1);
        let got = heard(&mut ours, "<W1AW/0KS> K1ABC EM12", 60);
        assert_eq!(got, "<W1AW/0KS> K1ABC EM12");
        assert!(matches!(
            crate::qso::parse_ft8_message(&got),
            ParsedMessage::Directed { ref to, ref from, .. } if to == "W1AW/0KS" && from == "K1ABC"
        ));
    }

    #[test]
    fn special_event_uses_its_call_and_sends_ours_hourly() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = app_as(&dir, "W1AW", &["--qrz-api-key", "TEST-KEY-1234"]);
        let home = std::path::absolute(&a.cfg.adif).unwrap();
        a.record_logged_qso(qso("K1ABC"));
        a.apply_command("run CQ");
        assert!(a.apply_command("activate event route66 GB13ABC").starts_with("FT8 cannot send"));
        assert!(a.apply_command("activate event route66 w6a").starts_with("activating ROUTE66 as W6A"));
        assert_eq!(a.qso.my_call, "W6A");
        assert!(a.run.is_none() && !a.qso.tx_enabled, "a new callsign must not go out unasked");

        a.apply_command("run");
        assert!(a.qso.current_tx_message().starts_with("CQ W6A "));
        assert_eq!(a.id_due().as_deref(), Some("DE W1AW"));
        // The identification moves nothing on.
        a.tx_in_progress = true;
        a.tx_is_id = true;
        a.on_tx_finished();
        assert!(a.id_due().is_none() && a.qso.stage == QsoStage::CallingCq);
        a.last_id = Instant::now().checked_sub(Duration::from_secs(50 * 60));
        assert!(a.id_due().is_some(), "replaces a CQ at 45 minutes");
        a.qso.active_tx = TxSlot::Tx2;
        assert!(a.id_due().is_none(), "but not an exchange before 55");
        assert!(a.run_status().starts_with("ROUTE66 0 QSOs"), "{}", a.run_status());

        let mut rec = qso("K2DEF");
        rec.station_callsign = "W6A".into();
        a.record_logged_qso(rec);
        let text = std::fs::read_to_string(&a.cfg.adif).unwrap();
        assert!(text.contains("<OPERATOR:4>W1AW") && text.contains("<MY_SIG:7>ROUTE66"));
        assert!(crate::logbook::read_qsos(&a.cfg.adif).unwrap()[0].other_call);

        // The config keeps our own call, and the log name brings the event back.
        a.stop_run();
        let saved = UserSettings::from_config(&a.cfg);
        assert_eq!(saved.call, "W1AW");
        assert_eq!(a.cfg.normalized_call(), "W6A");

        a.apply_command("activate off");
        assert_eq!((a.qso.my_call.as_str(), a.cfg.adif.clone()), ("W1AW", home));
        assert!(a.id_due().is_none());
    }

    #[test]
    fn event_calls_and_the_hourly_id_survive_encoding() {
        for msg in ["CQ W6A EM28", "DE N0TRG", "DE KD8ABC"] {
            let audio = encode_tx_audio(msg, 1500.0, Mode::Ft8, 0.5).unwrap();
            let mut session = ft8_queue_engine::Session::new(None, 1);
            let heard = session.decode_window(&audio, ft8_queue_engine::NATIVE_SAMPLE_RATE, 0);
            assert!(heard.iter().any(|d| d.message == msg), "{msg}: {heard:?}");
        }
        for ok in ["W6A", "K0A", "N0TRG", "W1AW", "VE3ABC", "2E0ABC"] {
            assert!(crate::logbook::standard_call(ok).is_some(), "{ok}");
        }
        for ok in ["W1AW/0KS", "W1AW/4", "VE3/W1AW"] {
            assert!(crate::logbook::event_call(ok).is_some(), "{ok}");
        }
        for bad in ["GB13ABC", "W6", "ABC/DEF", "W1AW/0/KS", "W1AW/MOBILE1"] {
            assert!(crate::logbook::event_call(bad).is_none(), "{bad}");
        }
        for bad in ["W1AW/4", "GB13ABC", "W6", "ABC", "K1ABCD"] {
            assert!(crate::logbook::standard_call(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn activation_logs_to_its_own_file_and_returns_home() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = app(&dir, &[]);
        let home = std::path::absolute(&a.cfg.adif).unwrap();
        a.record_logged_qso(qso("K1ABC"));
        assert!(a.apply_command("activate nonsense").starts_with("usage"));
        assert!(a.apply_command("activate us-1234").starts_with("activating US-1234"));
        assert!(a.cfg.adif.to_string_lossy().contains("pota-US-1234"));
        assert!(!home.exists());
        // Worked at home today, but new to this park.
        assert!(!a.queue.was_worked_today("K1ABC", "20M"));
        a.apply_command("run");
        a.record_logged_qso(qso("K1ABC"));
        let text = std::fs::read_to_string(&a.cfg.adif).unwrap();
        assert!(text.contains("<MY_SIG:4>POTA") && text.contains("<MY_SIG_INFO:7>US-1234"));
        let status = a.run_status();
        assert!(status.starts_with("US-1234 ") && status.contains("/10"), "{status}");
        a.apply_command("run off");
        let park = a.cfg.adif.clone();
        assert!(a.apply_command("activate off").contains("home log"));
        assert_eq!(a.cfg.adif, home);
        assert!(!park.exists());
        assert!(std::fs::read_to_string(&home).unwrap().contains("K1ABC"));
        assert!(a.queue.was_worked_today("K1ABC", "20M") || qso("K1ABC").qso_date != chrono::Utc::now().format("%Y%m%d").to_string());
        let (logs, _) = crate::logbook::list(&home);
        assert_eq!(logs.len(), 2);
        assert_eq!(logs[1].qsos, 1);
    }

    #[test]
    fn run_pauses_without_a_key_press_and_am_settings_apply() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = app(&dir, &[]);
        a.apply_command("run");
        a.last_key = Instant::now().checked_sub(Duration::from_secs(601)).unwrap();
        a.tick();
        assert!(a.operator_halt && !a.qso.tx_enabled && a.run.is_some());
        assert!(a.run_status().contains("PAUSED"));
        press(&mut a, KeyCode::Char('T'));
        a.tick();
        assert!(a.qso.tx_enabled && !a.operator_halt);

        assert_eq!(a.apply_command("am max unlimited"), "answering machine holds unlimited callers");
        assert_eq!(a.am.max, 0);
        a.apply_command("am order far");
        assert_eq!(a.am.order, AmOrder::Far);
        a.focused = Pane::Answering;
        press(&mut a, KeyCode::Char('m'));
        press(&mut a, KeyCode::Char('o'));
        assert_eq!(a.modal, ModalState::AmOrder { sel: 4 });
        press(&mut a, KeyCode::Down);
        assert_eq!(a.am.order, AmOrder::Far);
        press(&mut a, KeyCode::Enter);
        assert_eq!((a.am.max, a.am.order, &a.modal), (12, AmOrder::Recent, &ModalState::None));
        press(&mut a, KeyCode::Char('o'));
        press(&mut a, KeyCode::Char('3'));
        assert_eq!(a.am.order, AmOrder::Loud);
        press(&mut a, KeyCode::Char('o'));
        press(&mut a, KeyCode::Esc);
        assert_eq!((a.am.order, &a.modal), (AmOrder::Loud, &ModalState::None));
    }

    #[test]
    fn run_shows_the_answering_machine_in_place_of_queue_and_heard() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = app(&dir, &[]);
        a.focused = Pane::Queue;
        press(&mut a, KeyCode::Char('O'));
        assert_eq!(a.focused, Pane::Answering);
        for _ in 0..6 {
            press(&mut a, KeyCode::Tab);
            assert!(!matches!(a.focused, Pane::Queue | Pane::RecentCqs));
        }
        for (w, h) in [(50, 40), (120, 32)] {
            let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, h)).unwrap();
            t.draw(|f| crate::ui::render(f, &a.snapshot())).unwrap();
            let screen: String = t.backend().buffer().content.iter().map(|c| c.symbol()).collect();
            assert!(screen.contains("(0) recent") && screen.contains("no callers waiting"));
            assert!(!screen.contains("Call Queue (") && !screen.contains("Recent CQs ("));
        }
        a.focused = Pane::Answering;
        press(&mut a, KeyCode::Char('O'));
        assert_eq!(a.focused, Pane::Queue);
    }

    #[test]
    fn run_returns_to_cq_after_each_contact_on_the_held_frequency() {
        let dir = tempfile::tempdir().unwrap();
        let mut a = app(&dir, &[]);
        a.apply_command("tx-freq 1800");
        a.queue.armed = true;
        press(&mut a, KeyCode::Char('O'));
        let even = a.qso.tx_even;
        assert_eq!(a.qso.stage, QsoStage::CallingCq);
        assert!(a.qso.current_tx_message().starts_with("CQ POTA "));
        assert_eq!(a.qso.tx_freq_hz, 1800.0);

        directed(&mut a, "W1AW", DirectedPayload::Grid("FN31".into()));
        directed(&mut a, "K1ABC", DirectedPayload::Grid("FN42".into()));
        assert_eq!(a.qso.dx_call, "W1AW");
        assert_eq!(a.qso.tx_freq_hz, 1800.0);
        sent(&mut a);
        directed(&mut a, "W1AW", DirectedPayload::RReport(-8));
        sent(&mut a); // our RR73: logged, and the waiting caller is next
        assert_eq!(a.session_counts().0, 1);
        assert_eq!(a.qso.dx_call, "K1ABC");

        directed(&mut a, "K1ABC", DirectedPayload::RReport(-3));
        sent(&mut a);
        assert_eq!(a.session_counts().0, 2);
        assert_eq!(a.qso.stage, QsoStage::CallingCq);
        assert!(a.qso.tx_enabled);
        assert_eq!(a.qso.tx_even, even);
        assert!(a.qso.current_tx_message().starts_with("CQ POTA "));

        // They missed our RR73: send it again without logging them twice.
        directed(&mut a, "K1ABC", DirectedPayload::RReport(-3));
        assert_eq!(a.qso.active_tx, TxSlot::Tx4);
        sent(&mut a);
        assert_eq!(a.session_counts().0, 2);
        assert_eq!(a.qso.stage, QsoStage::CallingCq);
    }

    #[test]
    fn run_stops_on_halt_and_holds_its_settings() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        let mut a = app(&dir, &["--config", config.to_str().unwrap()]);
        a.apply_command("run SOTA");
        a.apply_command("tx-freq 2100");
        press(&mut a, KeyCode::Char('f'));
        assert!(a.qso.hold_tx_freq);
        a.save_user_settings().unwrap();
        let s = UserSettings::load(&config).unwrap();
        assert_eq!((s.run_directive.as_str(), s.run_freq), ("SOTA", Some(2100.0)));

        // Esc pauses; T resumes the CQ.
        press(&mut a, KeyCode::Esc);
        a.try_queue_pick();
        assert!(!a.qso.tx_enabled);
        press(&mut a, KeyCode::Char('T'));
        a.try_queue_pick();
        assert!(a.qso.tx_enabled && a.run.is_some());

        press(&mut a, KeyCode::Char('H'));
        a.try_queue_pick();
        assert!(a.run.is_none() && !a.qso.tx_enabled && !a.qso.hold_tx_freq);

        a.apply_command("run on none");
        assert!(a.qso.current_tx_message().starts_with("CQ "));
        assert!(!a.qso.current_tx_message().contains("SOTA"));
        a.trip_tx_safety("test".into());
        assert!(a.run.is_none());
        assert!(a.apply_command("run").contains("locked out"));
        assert!(a.run.is_none() && !a.qso.tx_enabled);
    }

    #[test]
    fn logbook_screen_rotates_and_renames_and_the_config_follows() {
        let dir = TempDir::new().unwrap();
        let config = dir.path().join("config.json");
        let mut a = app(&dir, &["--config", config.to_str().unwrap()]);
        a.save_user_settings().unwrap();
        let first = a.cfg.adif.clone();
        a.record_logged_qso(qso("K1ABC"));
        std::fs::write(pending_path(&first), "[]").unwrap();

        press(&mut a, KeyCode::Char('L'));
        let view = a.snapshot().logbook.unwrap();
        assert_eq!((view.logs.len(), view.qsos.len()), (1, 1));

        // n: the prompt starts with today's date.
        press(&mut a, KeyCode::Char('n'));
        let ModalState::Logbook { prompt: Some(p), .. } = a.modal.clone() else { panic!("no prompt") };
        assert!(p.new_log && p.input.starts_with(&chrono::Utc::now().format("%Y-%m-%d").to_string()));
        press(&mut a, KeyCode::Enter);
        let second = a.cfg.adif.clone();
        assert_eq!(second, dir.path().join(format!("{}.adi", p.input)));
        let view = a.snapshot().logbook.unwrap();
        assert_eq!((view.logs.len(), view.qsos.len(), view.logs[1].qsos), (2, 0, 1));
        assert!(!first.exists());
        assert_eq!(a.log_total, 0);
        assert!(a.queue.was_worked_today("K1ABC", "40M"), "worked-before kept");
        assert!(pending_path(&second).exists() && !pending_path(&first).exists());
        assert_eq!(UserSettings::load(&config).unwrap().adif, second);

        // The next QSO goes to the new log, and the open screen shows it.
        a.record_logged_qso(qso("K2DEF"));
        assert_eq!(a.snapshot().logbook.unwrap().qsos[0].call, "K2DEF");

        // r: the suggestion is date-prefixed; typing replaces it.
        press(&mut a, KeyCode::Char('r'));
        a.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        for c in "pota".chars() {
            press(&mut a, KeyCode::Char(c));
        }
        press(&mut a, KeyCode::Enter);
        assert_eq!(a.cfg.adif, dir.path().join("pota.adi"));
        assert_eq!(UserSettings::load(&config).unwrap().adif, dir.path().join("pota.adi"));
        assert_eq!(a.snapshot().logbook.unwrap().qsos.len(), 1);

        press(&mut a, KeyCode::Esc);
        assert!(a.snapshot().logbook.is_none() && a.modal == ModalState::None);
    }

    #[test]
    fn distance_units_toggle_and_persist() {
        let dir = TempDir::new().unwrap();
        let config = dir.path().join("config.json");
        let mut a = app(&dir, &["--config", config.to_str().unwrap()]);
        assert_eq!(a.snapshot().units.distance(1609.344), "1609km");
        press(&mut a, KeyCode::Char('U'));
        assert_eq!(a.snapshot().units.distance(1609.344), "1000mi");
        a.save_user_settings().unwrap();
        assert_eq!(UserSettings::load(&config).unwrap().units, Units::Imperial);
        a.apply_command("units metric");
        assert_eq!(a.snapshot().units, Units::Metric);
        press(&mut a, KeyCode::Char('B'));
        press(&mut a, KeyCode::Char('U'));
        assert_eq!(a.snapshot().units, Units::Imperial);
        assert!(matches!(a.modal, ModalState::HeardMe { .. }), "the screen stays open");
    }

    #[test]
    fn power_step_drives_keys_and_relative_command_and_persists() {
        let dir = TempDir::new().unwrap();
        let config = dir.path().join("config.json");
        let mut a = app(&dir, &["--config", config.to_str().unwrap()]);
        let drive = |a: &App| a.radio_state.tx_drive_pct.unwrap();
        a.radio_state.tx_power_w = None;
        a.apply_command("power 30");
        press(&mut a, KeyCode::Char('='));
        assert_eq!(drive(&a), 35, "default step");
        a.apply_command("power-step 2");
        press(&mut a, KeyCode::Char('-'));
        assert_eq!(drive(&a), 33);
        a.apply_command("power +");
        assert_eq!(drive(&a), 35);
        a.apply_command("power -");
        a.apply_command("pwr -10%");
        assert_eq!(drive(&a), 23);
        a.apply_command("power +7");
        assert_eq!(drive(&a), 30, "a signed number is a change, not a setting");
        assert!(a.apply_command("power +x").starts_with("usage"));
        assert!(a.apply_command("power-step 0").starts_with("usage"));
        // The output limit still blocks a raise.
        a.radio_state.tx_power_w = Some(a.cfg.max_tx_watts);
        assert!(a.apply_command("power +").starts_with("Not raising"));
        assert_eq!(drive(&a), 30);
        a.save_user_settings().unwrap();
        assert_eq!(UserSettings::load(&config).unwrap().power_step, 2);
    }

    #[test]
    fn swr_steps_are_decimals_and_move_the_limit() {
        for (text, want) in [("2", 0.2), (".2", 0.2), ("0.2", 0.2), ("02", 0.02), (".02", 0.02), ("15", 0.15)] {
            assert_eq!(parse_swr_step(text), Ok(want), "{text}");
        }
        for text in ["", "0", "00", "1.5", "2.0", "200", "-2", "x", "."] {
            assert!(parse_swr_step(text).is_err(), "{text}");
        }

        let dir = TempDir::new().unwrap();
        let config = dir.path().join("config.json");
        let mut a = app(&dir, &["--config", config.to_str().unwrap()]);
        a.apply_command("swr +");
        assert_eq!(a.cfg.max_swr, 2.1);
        a.apply_command("swr -2");
        assert_eq!(a.cfg.max_swr, 1.9);
        a.apply_command("swr +02");
        assert_eq!(a.cfg.max_swr, 1.92);
        a.apply_command("swr-step .02");
        a.apply_command("swr -");
        assert_eq!(a.cfg.max_swr, 1.9);
        a.apply_command("swr 2");
        assert_eq!(a.cfg.max_swr, 2.0, "without a sign it is the limit itself");
        a.apply_command("swr 1.05");
        a.apply_command("swr -5");
        assert_eq!(a.cfg.max_swr, 1.0, "stops at 1.0 rather than switching off");
        a.apply_command("swr 0");
        a.apply_command("swr +");
        assert_eq!(a.cfg.max_swr, 0.0);
        a.save_user_settings().unwrap();
        assert_eq!(UserSettings::load(&config).unwrap().swr_step, 0.02);
    }

    #[test]
    fn overrunning_tx_unkeys_the_radio() {
        let dir = TempDir::new().unwrap();
        let mut a = app(&dir, &[]);
        let sent = record_commands(&mut a);
        let mut clock = SlotClock::now(a.mode);
        clock.slot_index = 100;
        a.last_tx_slot_index = Some(100);
        a.tx_in_progress = true;
        a.check_tx_overrun(clock);
        clock.slot_index = 101;
        a.check_tx_overrun(clock);
        assert!(a.tx_in_progress && sent.try_recv().is_err(), "a late finish is tolerated");
        clock.slot_index = 102;
        a.check_tx_overrun(clock);
        assert!(!a.tx_in_progress);
        assert!(matches!(sent.try_recv(), Ok(RadioCommand::AbortTx)));
    }

    #[test]
    fn overrun_check_survives_utc_midnight() {
        let dir = TempDir::new().unwrap();
        let mut a = app(&dir, &[]);
        let sent = record_commands(&mut a);
        let mut clock = SlotClock::now(a.mode);
        a.last_tx_slot_index = Some(5759);
        a.tx_in_progress = true;
        clock.slot_index = 0;
        a.check_tx_overrun(clock);
        assert!(a.tx_in_progress, "the next slot, not an overrun");
        clock.slot_index = 1;
        a.check_tx_overrun(clock);
        assert!(!a.tx_in_progress);
        assert!(matches!(sent.try_recv(), Ok(RadioCommand::AbortTx)));
    }

    #[test]
    fn session_counts_follow_the_callsign() {
        let dir = TempDir::new().unwrap();
        let mut a = app(&dir, &[]);
        let work = |a: &mut App, call: &str| {
            let band = a.cur_band().to_string();
            a.record_logged_qso(AdifRecord { band, ..qso(call) });
        };
        work(&mut a, "K1ABC");
        assert_eq!(a.session_counts(), (1, 1));
        a.apply_command("activate event W1AW W1AW/0");
        assert_eq!(a.session_counts(), (0, 0));
        work(&mut a, "K2ABC");
        work(&mut a, "K3ABC");
        assert_eq!(a.session_counts(), (2, 2));
        a.apply_command("activate off");
        assert_eq!(a.session_counts(), (1, 1));
        a.apply_command("activate event W1AW W1AW/0");
        assert_eq!(a.session_counts(), (2, 2), "kept for the rest of the session");
    }

    #[test]
    fn a_new_cq_takes_the_preferred_slot() {
        let dir = TempDir::new().unwrap();
        let mut a = app(&dir, &[]);
        a.qso.tx_even = false;
        press(&mut a, KeyCode::Char('C'));
        assert!(a.qso.tx_even, "even unless told otherwise");
        a.apply_command("cq-slot odd");
        a.apply_command("cq");
        assert!(!a.qso.tx_even);
        a.qso.tx_even = true;
        press(&mut a, KeyCode::Char('O'));
        assert!(!a.qso.tx_even);
        press(&mut a, KeyCode::Char('E'));
        assert!(a.qso.tx_even, "E still flips a running CQ");
    }

    #[test]
    fn aborted_tx_is_not_counted_or_logged() {
        let dir = TempDir::new().unwrap();
        let mut a = app(&dir, &[]);
        a.qso.start_reply_to_cq("K6JJ", None, -5, 1000.0, true);
        a.qso.on_directed_to_me("K6JJ", &DirectedPayload::RReport(-3), -5, 1000.0, true, 3_573_000, Mode::Ft8);
        a.maybe_start_tx(on_air_now(&a));
        assert!(a.tx_in_progress);
        a.on_tx_aborted();
        assert!(!a.tx_in_progress);
        assert!(!a.qso.logged_current_dx, "their RR73 never went out");
        assert_eq!(a.session_counts().0, 0);
        assert_eq!(a.qso.dx_call, "K6JJ", "still being worked");
    }

    #[test]
    fn heard_me_selection_stays_on_its_station() {
        let dir = TempDir::new().unwrap();
        let mut a = app(&dir, &[]);
        let spot = |rx: &str, t: i64| crate::heardme::RawSpot {
            seq: None,
            sender: "N0CALL".into(),
            receiver: rx.into(),
            receiver_grid: "PM95".into(),
            snr_db: -10,
            band: "20M".into(),
            mode: "FT8".into(),
            freq_hz: 14_074_000,
            time_unix: t,
        };
        let now = unix_now() as i64;
        a.heard.add(&spot("AA1AA", now - 20), "N0CALL", "FN31");
        a.heard.add(&spot("BB2BB", now - 10), "N0CALL", "FN31");
        a.modal = ModalState::HeardMe { sel: 1 };
        // A newer report arrives, pushing AA1AA down a row.
        let (tx, rx) = crossbeam_channel::unbounded();
        a.heard_client = Some(crate::heardme::HeardMeClient::detached(rx));
        tx.send(crate::heardme::HeardEvent::Spot(spot("CC3CC", now))).unwrap();
        a.drain_heard();
        assert!(matches!(a.modal, ModalState::HeardMe { sel: 2 }));
    }

    fn keyed(app: &mut App, watts: f32, swr: f32) {
        app.tx_in_progress = true;
        app.qso.tx_enabled = true;
        app.radio_state.tx_power_w = Some(watts);
        app.radio_state.tx_swr = Some(swr);
        app.tx_active_since = Some(Instant::now() - Duration::from_secs(2));
    }

    #[test]
    fn defaults_are_35w_and_2_0_swr() {
        let dir = TempDir::new().unwrap();
        let a = app(&dir, &[]);
        assert_eq!(a.cfg.max_tx_watts, 35.0);
        assert_eq!(a.cfg.max_swr, 2.0);
    }

    #[test]
    fn over_power_stops_tx_and_locks_out_until_cleared() {
        let dir = TempDir::new().unwrap();
        let mut a = app(&dir, &["--arm"]);
        keyed(&mut a, 50.0, 1.2);
        a.check_tx_safety();
        assert!(a.tx_lockout.as_deref().unwrap().contains("power"));
        assert!(!a.tx_in_progress && !a.qso.tx_enabled && !a.queue.armed);
        // Locked out: nothing may start transmitting.
        a.qso.tx_enabled = true;
        let clock = SlotClock::now(a.mode);
        a.maybe_start_tx(clock);
        assert!(!a.tx_in_progress);
        a.apply_command("safety reset");
        assert!(a.tx_lockout.is_none());
    }

    #[test]
    fn overage_cuts_drive_5_percent_three_times_before_lockout() {
        let dir = TempDir::new().unwrap();
        let mut a = app(&dir, &["--arm"]);
        a.radio_state.tx_drive_pct = Some(50);
        for (i, want) in [45u8, 40, 35].iter().enumerate() {
            keyed(&mut a, 50.0, 1.2);
            a.check_tx_safety();
            assert!(a.tx_lockout.is_none(), "try {i}");
            assert_eq!(a.radio_state.tx_drive_pct, Some(*want));
            assert!(a.qso.tx_enabled && a.queue.armed, "keeps trying");
            assert!(!a.tx_in_progress);
            assert!(a.snapshot().safety_alert.is_none());
        }
        keyed(&mut a, 50.0, 1.2);
        a.check_tx_safety();
        assert!(a.tx_lockout.as_deref().unwrap().contains("3 drive cut"));
        assert_eq!(a.radio_state.tx_drive_pct, Some(35));
        assert!(a.snapshot().safety_alert.is_some());
    }

    #[test]
    fn failing_qrz_upload_stays_pending_and_quit_does_not_wait() {
        let dir = TempDir::new().unwrap();
        // Accepts connections (via the backlog) but never answers.
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/api", server.local_addr().unwrap());
        let mut a = app(&dir, &["--qrz-api-key", "TEST-KEY-1234"]);
        let file = pending_path(&a.cfg.adif);
        let timing = QrzTiming {
            timeout: Duration::from_millis(300),
            ..QrzTiming::default()
        };
        a.qrz = QrzWorker::spawn(url.clone(), file.clone(), timing);
        a.qso.dx_call = "K1ABC".into();
        a.qso.rst_rcvd = Some(-10);
        let rec = a.qso.log_if_reports_exchanged(14_074_000, Mode::Ft8).unwrap();
        a.record_logged_qso(rec);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !a.event_log.iter().any(|l| l.contains("queued for retry")) {
            assert!(Instant::now() < deadline, "{:?}", a.event_log);
            std::thread::sleep(Duration::from_millis(20));
            a.tick();
        }
        assert_eq!(a.logged.as_ref().unwrap().1.qrz, QrzStatus::Pending);
        assert!(!a.event_log.iter().any(|l| l.contains("TEST-KEY-1234")));

        // A second upload is in flight when we quit.
        a.qrz = QrzWorker::spawn(url, file.clone(), QrzTiming::default());
        a.qrz.set_key(Some("TEST-KEY-1234"));
        std::thread::sleep(Duration::from_millis(100));
        let start = Instant::now();
        a.shutdown();
        assert!(start.elapsed() < Duration::from_secs(5));
        let saved = std::fs::read_to_string(&file).unwrap();
        assert!(saved.contains("K1ABC") && !saved.contains("TEST-KEY"), "{saved}");

        let b = app(&dir, &[]);
        assert_eq!(b.qrz.pending_count(), 1);
        assert!(b.event_log.iter().any(|l| l.contains("held until an API key")));
    }

    #[test]
    fn logged_qso_comment_carries_radio_power_percent() {
        let dir = TempDir::new().unwrap();
        let mut a = app(&dir, &[]);
        a.radio_state.tx_drive_pct = Some(42);
        a.qso.dx_call = "K1ABC".into();
        a.qso.rst_rcvd = Some(-10);
        let rec = a.qso.log_if_reports_exchanged(14_074_000, Mode::Ft8).unwrap();
        a.record_logged_qso(rec);
        let log = std::fs::read_to_string(&a.cfg.adif).unwrap();
        assert!(log.contains("| F8NT | PWR 42%"), "{log}");
    }

    #[test]
    fn am_caller_survives_the_tx_turn_limit_until_they_call_again() {
        let dir = TempDir::new().unwrap();
        let mut a = app(&dir, &[]);
        a.qso.max_step_attempts = 2;
        let report = DirectedPayload::Report(1);
        a.am.observe("N0REX", &report, -20, 1000.0, true, Instant::now());
        assert!(a.try_answering_machine());
        assert!(a.am.is_empty());
        for _ in 0..2 {
            a.tx_in_progress = true;
            a.on_tx_finished();
        }
        assert!(a.am.is_empty(), "still waiting for the reply slot");
        a.reply_window_closed();
        assert_eq!(a.am.len(), 1, "back on the list");
        assert!(a.am.entries[0].tried);
        assert!(!a.try_answering_machine(), "not retried until heard again");
        a.am.observe("N0REX", &report, -18, 1000.0, true, Instant::now());
        assert!(a.try_answering_machine());
    }

    #[test]
    fn waiting_caller_preempts_an_unanswered_queue_call_but_not_a_qso() {
        let dir = TempDir::new().unwrap();
        let mut a = app(&dir, &[]);
        let report = DirectedPayload::Report(1);
        let turn = |a: &mut App| {
            a.tx_in_progress = true;
            a.on_tx_finished();
        };
        // A QSO in progress (they have answered) is not interrupted.
        a.qso.start_reply_to_cq("K1ABC", None, -5, 1000.0, true);
        a.queue.active_call = Some("K1ABC".into());
        a.queue.active_heard_reply = true;
        a.am.observe("N0REX", &report, -20, 1000.0, true, Instant::now());
        turn(&mut a);
        assert_eq!(a.qso.dx_call, "K1ABC");
        assert_eq!(a.am.len(), 1);
        // An unanswered call is dropped after that turn.
        a.queue.active_heard_reply = false;
        turn(&mut a);
        assert_eq!(a.qso.dx_call, "N0REX");
        assert!(a.am.is_empty() && a.qso.tx_enabled);
    }

    #[test]
    fn band_change_clears_panes_but_keeps_the_queue() {
        let dir = TempDir::new().unwrap();
        let mut a = app(&dir, &["--band", "20m"]);
        a.radio_state.dial_freq_hz = 14_074_000;
        a.check_band_change();
        a.apply_command("add K1ABC");
        a.apply_command("add K2DEF --band 40m --mode ft8");
        a.radio_state.connected = true;
        a.connected_since = Some(Instant::now() - Duration::from_secs(60));
        a.am.observe("N0REX", &DirectedPayload::Report(1), -5, 1000.0, true, Instant::now());
        a.queue.on_decode_cq("W1AW", None, None, "CQ W1AW".into(), -5, 0.0, 900.0, "20M", "FT8", true, Instant::now());
        a.qso.start_reply_to_cq("W1AW", None, -5, 900.0, true);
        a.check_band_change(); // same band: nothing happens
        assert_eq!(a.am.len(), 1);
        a.radio_state.dial_freq_hz = 7_074_000;
        a.check_band_change();
        assert!(a.am.is_empty() && a.decodes.is_empty() && a.qso.dx_call.is_empty());
        assert!(!a.qso.tx_enabled);
        assert!(a.queue.sorted_recent_cqs(Instant::now()).is_empty());
        // Only the entry added for the new band survives.
        let calls: Vec<_> = a.queue.flat_entries().into_iter().map(|(_, e)| e.call).collect();
        assert_eq!(calls, ["K2DEF"]);
    }

    #[test]
    fn band_sync_right_after_connect_keeps_the_queue() {
        let dir = TempDir::new().unwrap();
        let mut a = app(&dir, &["--band", "20m"]);
        a.radio_state.connected = true;
        a.radio_state.dial_freq_hz = 14_074_000;
        a.check_band_change();
        a.apply_command("add K1ABC");
        a.radio_state.dial_freq_hz = 7_074_000;
        a.check_band_change();
        assert_eq!(a.queue.flat_entries().len(), 1);
    }

    #[test]
    fn rr73_is_sent_when_their_r_report_arrives_during_our_transmission() {
        let dir = TempDir::new().unwrap();
        let mut a = app(&dir, &[]);
        a.qso.start_reply_to_cq("K5RJM", None, -13, 1498.0, true);
        let on_air = |a: &mut App| {
            a.tx_in_progress = true;
        a.tx_in_progress = true;
            a.tx_sent = Some((a.qso.active_tx, a.qso.dx_call.clone(), a.qso.rst_sent));
        };
        let rx = |a: &mut App, p: DirectedPayload| {
            a.qso.on_directed_to_me("K5RJM", &p, -13, 1498.0, true, 3_573_000, Mode::Ft8);
        };
        rx(&mut a, DirectedPayload::Grid("EM12".into()));
        on_air(&mut a); // sending Tx2
        rx(&mut a, DirectedPayload::RReport(-16)); // decoded mid-transmission
        a.on_tx_finished();
        assert!(a.qso.tx_enabled, "RR73 still to send");
        assert_eq!(a.qso.active_tx, crate::qso::TxSlot::Tx4);
        assert!(!a.qso.logged_current_dx);
        on_air(&mut a); // sending RR73
        a.on_tx_finished();
        assert!(a.qso.logged_current_dx && !a.qso.tx_enabled);
    }

    fn on_air_now(a: &App) -> SlotClock {
        let mut c = SlotClock::now(a.mode);
        c.elapsed_s = 0.1;
        c.is_even = a.qso.tx_even;
        c
    }

    #[test]
    fn last_attempt_waits_for_the_reply_slot() {
        let dir = TempDir::new().unwrap();
        let mut a = app(&dir, &[]);
        a.qso.max_step_attempts = 1;
        a.qso.start_reply_to_cq("K6JJ", None, -5, 1000.0, true);
        a.tx_in_progress = true;
        a.on_tx_finished();
        assert_eq!(a.qso.dx_call, "K6JJ", "not dropped before they can answer");
        a.maybe_start_tx(on_air_now(&a));
        assert!(!a.tx_in_progress, "no extra call beyond the limit");
        a.qso.on_directed_to_me("K6JJ", &DirectedPayload::Report(-3), -5, 1000.0, true, 3_573_000, Mode::Ft8);
        a.reply_window_closed();
        assert_eq!(a.qso.dx_call, "K6JJ", "their answer counts");
        a.tx_in_progress = true;
        a.on_tx_finished();
        a.reply_window_closed();
        assert!(a.qso.dx_call.is_empty(), "silence after the last attempt gives up");
    }

    #[test]
    fn never_transmits_the_dxcall_placeholder() {
        let dir = TempDir::new().unwrap();
        let mut a = app(&dir, &[]);
        // Dropping a target leaves its message slot selected; T then enables TX.
        for slot in [TxSlot::Tx1, TxSlot::Tx2, TxSlot::Tx3, TxSlot::Tx4, TxSlot::Tx5] {
            a.qso.start_reply_to_cq("K6JJ", None, -5, 1000.0, true);
            a.qso.active_tx = slot;
            a.drop_current_qso();
            press(&mut a, KeyCode::Char('T'));
            assert!(a.qso.tx_enabled, "{slot:?}");
            a.last_tx_slot_index = None;
            a.maybe_start_tx(on_air_now(&a));
            assert!(!a.tx_in_progress, "{slot:?} sent {}", a.qso.current_tx_message());
            press(&mut a, KeyCode::Char('T'));
        }
        // CQ needs no target.
        a.apply_command("cq");
        a.maybe_start_tx(on_air_now(&a));
        assert!(a.tx_in_progress);
    }

    #[test]
    fn a_late_rr73_keeps_the_reports_already_exchanged() {
        const DIAL: u64 = 14_074_000;
        let dir = TempDir::new().unwrap();
        let mut a = app(&dir, &[]);
        a.qso.start_reply_to_cq("K6JJ", Some("CM87"), -5, 1000.0, true);
        a.qso.on_directed_to_me("K6JJ", &DirectedPayload::Report(-2), -13, 1000.0, true, DIAL, Mode::Ft8);
        a.qso.note_report_sent("K6JJ", -13, DIAL);
        // Gave up, worked on someone else, then their RR73 turns up and the operator takes it.
        a.qso.clear_dx();
        a.qso.start_reply_to_cq("W1AW", None, -1, 900.0, true);
        let rec = a
            .qso
            .start_reply_to_directed("K6JJ", &DirectedPayload::Rr73, -20, 1000.0, true, false, DIAL, Mode::Ft8)
            .expect("logged");
        assert_eq!((rec.rst_rcvd.as_str(), rec.rst_sent.as_str()), ("-02", "-13"));
        assert_eq!(rec.grid, "CM87");

        // Another band knows nothing about it.
        a.qso.clear_dx();
        let rec = a
            .qso
            .start_reply_to_directed("K6JJ", &DirectedPayload::Rr73, -20, 1000.0, true, false, 7_074_000, Mode::Ft8)
            .expect("the operator's choice is still logged");
        assert_eq!(rec.rst_rcvd, "");
    }

    #[test]
    fn closing_message_without_reports_is_not_auto_logged() {
        let dir = TempDir::new().unwrap();
        let mut a = app(&dir, &[]);
        a.qso.start_reply_to_cq("K6JJ", None, -5, 1000.0, true);
        let rec = a.qso.on_directed_to_me("K6JJ", &DirectedPayload::Rrr, -16, 1000.0, true, 14_074_000, Mode::Ft8);
        assert!(rec.is_none());
    }

    #[test]
    fn sort_window_and_command_set_a_pair() {
        let dir = TempDir::new().unwrap();
        let config = dir.path().join("c.json");
        let mut a = app(&dir, &["--config", config.to_str().unwrap()]);
        a.focused = Pane::Queue;
        // Highlight Final, Tab to the second column, pick Far by its key.
        press(&mut a, KeyCode::Char('s'));
        for _ in 0..10 {
            press(&mut a, KeyCode::Down);
        }
        press(&mut a, KeyCode::Tab);
        press(&mut a, KeyCode::Char('6'));
        assert_eq!(a.queue.sort_label(), "Final+Far");
        assert!(matches!(a.modal, ModalState::None));
        a.apply_command("save");
        assert_eq!(UserSettings::load(&config).unwrap().queue_sort, "final+far");

        // x clears the second sort; a first-column or digit pick is a single sort.
        press(&mut a, KeyCode::Char('s'));
        press(&mut a, KeyCode::Char('x'));
        assert_eq!(a.queue.sort_label(), "Final");
        press(&mut a, KeyCode::Esc);
        a.apply_command("sort called-low loud");
        assert_eq!(a.queue.sort_label(), "Called\u{2191}+Loud");
        press(&mut a, KeyCode::Char('3'));
        assert_eq!(a.queue.sort_label(), "Loud");
        assert!(a.apply_command("sort final bogus").starts_with("unknown"));
        assert_eq!(a.queue.sort_label(), "Loud");

        let again = app(&dir, &["--queue-sort", "final+far"]);
        assert_eq!(again.queue.sort_label(), "Final+Far");
    }

    #[test]
    fn lever_unqueued_is_off_by_default_and_persists() {
        let dir = TempDir::new().unwrap();
        let config = dir.path().join("c.json");
        let mut a = app(&dir, &["--config", config.to_str().unwrap()]);
        assert!(!a.queue.lever_unqueued);
        assert!(a.apply_command("lever-unqueued maybe").starts_with("usage"));
        assert!(a.apply_command("lever-unqueued on").contains("ON"));
        a.apply_command("save");
        assert!(UserSettings::load(&config).unwrap().lever_unqueued);
    }

    #[test]
    fn transmission_waits_for_the_decode_and_rows_stay_in_slot_order() {
        let dir = TempDir::new().unwrap();
        let mut a = app(&dir, &[]);
        a.apply_command("cq");
        a.decode_pending = Some(15);
        let mut clock = on_air_now(&a);
        a.maybe_start_tx(clock);
        assert!(!a.tx_in_progress, "held for the decode");

        // It doesn't arrive in time: send anyway, and file the late rows before ours.
        clock.elapsed_s = DECODE_WAIT_S + 0.1;
        a.maybe_start_tx(clock);
        assert!(a.tx_in_progress);
        a.process_batch(DecodeBatch {
            utc_sec: 15,
            is_even: false,
            mode: Mode::Ft8,
            dial_freq_hz: 14_074_000,
            decodes: vec![ft8_queue_engine::Decode {
                message: "CQ K1ABC FN42".into(),
                snr_db: -5,
                dt_seconds: 0.1,
                freq_hz: 1000.0,
                ap_type: 0,
            }],
        });
        let kinds: Vec<bool> = a.decodes.iter().map(|r| r.kind == DecodeKind::MyTx).collect();
        assert_eq!(kinds, [false, true]);
    }

    #[test]
    fn wanted_sort_follows_the_log_and_the_band() {
        let dir = TempDir::new().unwrap();
        let adif = dir.path().join("log.adi");
        let mut worked = qso("K5ABC");
        worked.grid = "EM12".into();
        worked.band = "20m".into();
        append_adif_record(&adif, &worked).unwrap();
        let mut a = app(&dir, &[]);
        a.queue.band = "20M".into();
        let k = QueueKey::new("ANY", "ANY");
        for (call, grid) in [("K5XYZ", "EM12"), ("K4AAA", "EM77")] {
            a.queue.add(call, "", k.clone());
            a.queue.observe(call, -5, Some(grid));
        }
        a.apply_command("sort wanted");
        let snap = a.snapshot();
        assert_eq!(snap.queue_entries[0].1.call, "K4AAA", "Kentucky is new, Texas is not");
        assert_eq!(snap.queue_wanted, [Some("ST"), None]);
        assert!(a.apply_command("awards").contains("1 of 2 queued"));

        // On another band Texas is new again, and logging a state removes the want.
        a.queue.band = "40M".into();
        assert!(a.snapshot().queue_wanted.iter().all(Option::is_some));
        let mut ky = qso("K4ZZZ");
        ky.grid = "EM77".into();
        ky.band = "40m".into();
        a.record_logged_qso(ky);
        assert_eq!(a.snapshot().queue_entries[0].1.call, "K5XYZ");

        assert!(a.apply_command("awards nope").starts_with("usage"));
        assert!(a.apply_command("awards dxcc,was").contains("dxcc,was"));
    }

    #[test]
    fn hunt_pick_of_an_old_cq_is_not_dropped_or_counted_before_tx() {
        let dir = TempDir::new().unwrap();
        let mut a = app(&dir, &["--arm"]);
        a.queue.hunt = true;
        a.queue.max_calls = 1;
        a.apply_command("add KD2TDA");
        let old = Instant::now() - Duration::from_secs(200);
        a.queue.on_decode_cq("KD2TDA", None, None, "CQ KD2TDA".into(), -5, 0.0, 900.0, "20M", "FT8", true, old);
        a.queue.try_pick_next("20M", "FT8", false, Instant::now());
        assert!(a.queue.check_silence_watchdog(false, Instant::now()).is_none());
        assert_eq!(a.queue.flat_entries()[0].1.attempts, 0, "nothing sent yet");
        a.queue.count_call("KD2TDA");
        a.queue.count_call("KD2TDA");
        assert_eq!(a.queue.flat_entries()[0].1.attempts, 1);
    }

    #[test]
    fn halt_stays_off_until_the_operator_resumes() {
        let dir = TempDir::new().unwrap();
        let mut a = app(&dir, &["--arm"]);
        a.tx_used = true;
        a.qso.start_reply_to_cq("K1ABC", None, -5, 1000.0, true);
        a.handle_key(KeyEvent::new(KeyCode::Char('H'), KeyModifiers::NONE));
        // A pending courtesy 73 and an incoming call must not key the radio.
        a.pending_73.push(("W1AW".into(), a.qso.tx_even));
        a.qso.on_directed_to_me("K1ABC", &DirectedPayload::Report(-3), -5, 1000.0, true, 14_074_000, Mode::Ft8);
        a.maybe_start_tx(on_air_now(&a));
        assert!(!a.tx_in_progress);
        a.handle_key(KeyEvent::new(KeyCode::Char('T'), KeyModifiers::NONE));
        assert!(!a.operator_halt && a.qso.tx_enabled);
        a.pending_73.clear();
        a.maybe_start_tx(on_air_now(&a));
        assert!(a.tx_in_progress);
    }

    fn hear(a: &mut App, from: &str, payload: DirectedPayload) {
        let batch = DecodeBatch {
            utc_sec: 0,
            is_even: true,
            mode: Mode::Ft8,
            dial_freq_hz: a.radio_state.dial_freq_hz,
            decodes: Vec::new(),
        };
        a.handle_directed_to_me(from, &payload, -5, 1000.0, &batch, Instant::now());
    }

    #[test]
    fn their_73_after_logging_does_not_hold_the_queue() {
        let dir = TempDir::new().unwrap();
        let mut a = app(&dir, &["--arm"]);
        a.qso.start_reply_to_cq("K1ABC", None, -5, 1000.0, true);
        hear(&mut a, "K1ABC", DirectedPayload::RReport(-8));
        a.tx_in_progress = true;
        a.on_tx_finished();
        assert!(a.qso.logged_current_dx);
        hear(&mut a, "K1ABC", DirectedPayload::SeventyThree);
        assert!(a.queue.active_call.is_none() && !a.is_busy());
    }

    #[test]
    fn a_manual_call_or_cq_replaces_the_queue_target() {
        let dir = TempDir::new().unwrap();
        let mut a = app(&dir, &["--arm"]);
        a.queue.active_call = Some("W1AW".into());
        a.call_station("K1ABC", None, -5, 1000.0, true);
        assert!(a.queue.active_call.is_none());
        a.queue.active_call = Some("W1AW".into());
        a.apply_command("cq");
        assert!(a.queue.active_call.is_none());
    }

    #[test]
    fn nothing_transmits_outside_the_bands() {
        let dir = TempDir::new().unwrap();
        let mut a = app(&dir, &[]);
        a.apply_command("cq");
        a.radio_state.dial_freq_hz = 27_185_000;
        a.maybe_start_tx(on_air_now(&a));
        assert!(!a.tx_in_progress);
        a.check_band_change();
        assert!(!a.qso.tx_enabled);
    }

    #[test]
    fn a_repeating_station_stops_being_answered() {
        let dir = TempDir::new().unwrap();
        let mut a = app(&dir, &[]);
        a.qso.max_step_attempts = 3;
        let mut sent = 0;
        for _ in 0..50 {
            hear(&mut a, "K1ABC", DirectedPayload::Grid("FN42".into()));
            if a.qso.tx_enabled && !a.qso.attempts_exhausted() {
                sent += 1;
                a.tx_in_progress = true;
                a.on_tx_finished();
            }
            a.reply_window_closed();
        }
        assert_eq!(sent, 6, "two rounds of three, then silence");
        // Repeated R-reports after our RR73 are answered a limited number of times.
        sent = 0;
        a.qso.start_reply_to_cq("W1AW", None, -5, 1000.0, true);
        for _ in 0..20 {
            hear(&mut a, "W1AW", DirectedPayload::RReport(-8));
            if a.qso.tx_enabled {
                sent += 1;
                a.tx_in_progress = true;
                a.on_tx_finished();
            }
        }
        assert_eq!(sent, 3);
    }

    #[test]
    fn disconnected_radio_and_stale_qsy_reports_are_ignored() {
        let dir = TempDir::new().unwrap();
        let mut a = app(&dir, &[]);
        a.apply_command("cq");
        a.radio_state.connected = false;
        a.maybe_start_tx(on_air_now(&a));
        assert!(!a.tx_in_progress);
        a.apply_command("band 40m");
        let mut stale = a.radio_state.clone();
        stale.dial_freq_hz = 14_074_000;
        a.apply_radio_state(stale);
        assert_eq!(a.cur_band(), "40M");
    }

    #[test]
    fn clean_transmission_resets_the_backoff_count() {
        let dir = TempDir::new().unwrap();
        let mut a = app(&dir, &[]);
        a.radio_state.tx_drive_pct = Some(50);
        keyed(&mut a, 50.0, 1.2);
        a.check_tx_safety();
        assert_eq!(a.safety_backoffs, 1);
        a.tx_in_progress = true;
        a.on_tx_finished();
        assert_eq!(a.safety_backoffs, 0);
    }

    #[test]
    fn safety_popup_shows_until_dismissed_or_cleared() {
        let dir = TempDir::new().unwrap();
        let mut a = app(&dir, &[]);
        assert!(a.snapshot().safety_alert.is_none());
        keyed(&mut a, 50.0, 1.2);
        a.check_tx_safety();
        let alert = a.snapshot().safety_alert.expect("popup after trip");
        assert!(alert.reason.contains("power"));
        // Enter dismisses the pop-up but TX stays locked out.
        a.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(a.snapshot().safety_alert.is_none());
        assert!(a.tx_lockout.is_some());
        // A new trip shows it again.
        a.apply_command("safety reset");
        keyed(&mut a, 30.0, 3.0);
        a.check_tx_safety();
        assert!(a.snapshot().safety_alert.is_some());
        // Clearing the lockout removes it too.
        a.apply_command("safety reset");
        assert!(a.snapshot().safety_alert.is_none());
    }

    #[test]
    fn hot_pa_locks_out_only_when_a_limit_is_set() {
        let dir = TempDir::new().unwrap();
        let mut a = app(&dir, &[]);
        a.radio_state.pa_temp_c = Some(90.0);
        a.qso.tx_enabled = true;
        a.check_tx_safety();
        assert!(a.tx_lockout.is_none(), "off by default");

        assert!(a.apply_command("temp 20").starts_with("usage"));
        a.apply_command("temp 70");
        a.check_tx_safety();
        assert!(a.tx_lockout.as_deref().unwrap().contains("PA temperature 90"));
        assert!(!a.qso.tx_enabled);

        // Clearing the lockout while still hot trips again as soon as TX is enabled.
        a.apply_command("safety reset");
        a.check_tx_safety();
        assert!(a.tx_lockout.is_none(), "idle RX is left alone");
        a.queue.armed = true;
        a.check_tx_safety();
        assert!(a.tx_lockout.is_some() && !a.queue.armed);

        a.apply_command("safety reset");
        a.radio_state.pa_temp_c = Some(70.0);
        a.qso.tx_enabled = true;
        a.check_tx_safety();
        assert!(a.tx_lockout.is_none(), "at the limit is allowed");
        a.apply_command("temp off");
        assert_eq!(a.cfg.max_pa_temp, 0.0);
    }

    #[test]
    fn high_swr_trips_and_within_limits_does_not() {
        let dir = TempDir::new().unwrap();
        let mut a = app(&dir, &[]);
        keyed(&mut a, 30.0, 2.0); // at the limits: allowed
        a.check_tx_safety();
        assert!(a.tx_lockout.is_none());
        keyed(&mut a, 30.0, 2.6);
        a.check_tx_safety();
        assert!(a.tx_lockout.as_deref().unwrap().contains("SWR"));
    }

    #[test]
    fn key_down_grace_and_disabled_limits() {
        let dir = TempDir::new().unwrap();
        let mut a = app(&dir, &[]);
        keyed(&mut a, 90.0, 5.0);
        a.tx_active_since = Some(Instant::now()); // just keyed: transient ignored
        a.check_tx_safety();
        assert!(a.tx_lockout.is_none());
        let mut b = app(&dir, &["--max-tx-watts", "0", "--max-swr", "0"]);
        keyed(&mut b, 90.0, 5.0);
        b.check_tx_safety();
        assert!(b.tx_lockout.is_none());
    }
}

#[cfg(test)]
mod event_file_tests {
    use super::*;

    #[test]
    fn event_file_appends_and_rotates() {
        let dir = std::env::temp_dir().join(format!("f8nt-evt-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("f8nt-events.log");
        let mut f = EventFile::open(path.clone());
        f.write("first");
        f.write("second");
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text.lines().count(), 2);
        assert!(text.lines().next().unwrap().ends_with("Z first"), "{text}");
        // Reopening appends rather than truncating.
        let mut f = EventFile::open(path.clone());
        f.write("third");
        assert_eq!(std::fs::read_to_string(&path).unwrap().lines().count(), 3);
        // Past the size cap: previous generation kept, new file started.
        f.written = EVENT_LOG_MAX_BYTES;
        f.write("after-rotate");
        let rotated = dir.join("f8nt-events.log.1");
        assert_eq!(std::fs::read_to_string(&rotated).unwrap().lines().count(), 3);
        assert_eq!(std::fs::read_to_string(&path).unwrap().lines().count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
