//! FT8/FT4 message parser and automatic QSO sequencer (Tx1..Tx6).

use std::collections::HashMap;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use ft8_queue_engine::Mode;

use crate::adif::AdifRecord;
use crate::band::{freq_to_band, mode_name};

/// Payload of a directed FT8/FT4 message (`TOCALL FROMCALL <payload>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DirectedPayload {
    Grid(String),
    Report(i32),
    RReport(i32),
    Rr73,
    Rrr,
    SeventyThree,
    Other(String),
}

/// Parsed FT8/FT4 message structure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedMessage {
    Cq {
        directive: Option<String>,
        call: String,
        grid: Option<String>,
    },
    Directed {
        to: String,
        from: String,
        payload: DirectedPayload,
    },
    FreeText(String),
}

fn is_grid(tok: &str) -> bool {
    let b = tok.as_bytes();
    b.len() == 4
        && (b'A'..=b'R').contains(&b[0])
        && (b'A'..=b'R').contains(&b[1])
        && b[2].is_ascii_digit()
        && b[3].is_ascii_digit()
        && tok != "RR73"
}

fn is_callsign_like(tok: &str) -> bool {
    let clean = tok.trim_matches(|c| c == '<' || c == '>');
    if clean.len() < 3 || clean.len() > 14 {
        return false;
    }
    let has_alpha = clean.chars().any(|c| c.is_ascii_alphabetic());
    let has_digit = clean.chars().any(|c| c.is_ascii_digit());
    let valid_chars = clean
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '/');
    has_alpha && has_digit && valid_chars
}

fn strip_brackets(tok: &str) -> String {
    tok.trim_matches(|c| c == '<' || c == '>')
        .to_ascii_uppercase()
}

fn parse_signed_report(tok: &str) -> Option<i32> {
    if (tok.starts_with('+') || tok.starts_with('-')) && tok.len() >= 2 && tok.len() <= 3 {
        tok.parse::<i32>().ok()
    } else {
        None
    }
}

/// Parse an FT8/FT4 decoded message string.
pub fn parse_ft8_message(raw: &str) -> ParsedMessage {
    let msg = raw.trim();
    let toks: Vec<String> = msg
        .split_whitespace()
        .map(|s| s.to_ascii_uppercase())
        .collect();
    if toks.is_empty() {
        return ParsedMessage::FreeText(String::new());
    }

    // CQ / QRZ
    if toks[0] == "CQ" || toks[0] == "QRZ" {
        if toks.len() == 2 && is_callsign_like(&toks[1]) {
            return ParsedMessage::Cq {
                directive: None,
                call: strip_brackets(&toks[1]),
                grid: None,
            };
        }
        if toks.len() == 3 {
            if is_callsign_like(&toks[1]) {
                let grid = if is_grid(&toks[2]) {
                    Some(toks[2].clone())
                } else {
                    None
                };
                return ParsedMessage::Cq {
                    directive: None,
                    call: strip_brackets(&toks[1]),
                    grid,
                };
            } else if is_callsign_like(&toks[2]) {
                // CQ DX K1ABC
                return ParsedMessage::Cq {
                    directive: Some(toks[1].clone()),
                    call: strip_brackets(&toks[2]),
                    grid: None,
                };
            }
        }
        if toks.len() >= 4 && is_callsign_like(&toks[2]) {
            let grid = if is_grid(&toks[3]) {
                Some(toks[3].clone())
            } else {
                None
            };
            return ParsedMessage::Cq {
                directive: Some(toks[1].clone()),
                call: strip_brackets(&toks[2]),
                grid,
            };
        }
    }

    // Directed message: TOCALL FROMCALL [PAYLOAD]
    if toks.len() >= 2 && is_callsign_like(&toks[0]) && is_callsign_like(&toks[1]) {
        let to = strip_brackets(&toks[0]);
        let from = strip_brackets(&toks[1]);
        let payload = if toks.len() == 2 {
            DirectedPayload::Other(String::new())
        } else {
            let p = toks[2].as_str();
            if p == "RR73" {
                DirectedPayload::Rr73
            } else if p == "RRR" {
                DirectedPayload::Rrr
            } else if p == "73" {
                DirectedPayload::SeventyThree
            } else if let Some(rest) = p.strip_prefix('R') {
                if let Some(rpt) = parse_signed_report(rest) {
                    DirectedPayload::RReport(rpt)
                } else if is_grid(p) {
                    DirectedPayload::Grid(p.to_string())
                } else {
                    DirectedPayload::Other(toks[2..].join(" "))
                }
            } else if let Some(rpt) = parse_signed_report(p) {
                DirectedPayload::Report(rpt)
            } else if is_grid(p) {
                DirectedPayload::Grid(p.to_string())
            } else {
                DirectedPayload::Other(toks[2..].join(" "))
            }
        };
        return ParsedMessage::Directed { to, from, payload };
    }

    ParsedMessage::FreeText(msg.to_string())
}

/// Standard WSJT-X 6-message TX slots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxSlot {
    Tx1 = 0,
    Tx2 = 1,
    Tx3 = 2,
    Tx4 = 3,
    Tx5 = 4,
    Tx6 = 5,
}

impl TxSlot {
    pub const ALL: [TxSlot; 6] = [
        TxSlot::Tx1,
        TxSlot::Tx2,
        TxSlot::Tx3,
        TxSlot::Tx4,
        TxSlot::Tx5,
        TxSlot::Tx6,
    ];

    pub fn index(self) -> usize {
        self as usize
    }

    pub fn label(self) -> &'static str {
        match self {
            TxSlot::Tx1 => "Tx1",
            TxSlot::Tx2 => "Tx2",
            TxSlot::Tx3 => "Tx3",
            TxSlot::Tx4 => "Tx4",
            TxSlot::Tx5 => "Tx5",
            TxSlot::Tx6 => "Tx6",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QsoStage {
    Idle,
    CallingCq,
    Calling,
    ReportSent,
    RReportSent,
    Rr73Sent,
    Completed,
}

impl QsoStage {
    pub fn label(self) -> &'static str {
        match self {
            QsoStage::Idle => "IDLE",
            QsoStage::CallingCq => "CQ",
            QsoStage::Calling => "CALLING",
            QsoStage::ReportSent => "RPT SENT",
            QsoStage::RReportSent => "R-RPT SENT",
            QsoStage::Rr73Sent => "RR73 SENT",
            QsoStage::Completed => "LOGGED",
        }
    }
}

pub fn format_snr(snr: i32) -> String {
    let clamped = snr.clamp(-30, 30);
    if clamped >= 0 {
        format!("+{clamped:02}")
    } else {
        format!("-{:02}", -clamped)
    }
}

/// Most times RR73 / 73 is sent to one station that keeps asking.
const MAX_FINAL_SENDS: u32 = 3;

/// How long the reports of an unfinished exchange are kept, in case the station's closing
/// message arrives after we have moved on.
const EXCHANGE_MEMORY: Duration = Duration::from_secs(30 * 60);

/// What has passed between us and one station on one band.
#[derive(Debug, Clone)]
struct Exchange {
    rcvd: Option<i32>,
    /// The report as it actually went out.
    sent: Option<i32>,
    grid: String,
    started: DateTime<Utc>,
    touched: Instant,
}

/// Active QSO state and automatic FT8/FT4 TX sequencer.
#[derive(Debug, Clone)]
pub struct QsoSequencer {
    pub my_call: String,
    pub my_grid: String,
    pub cq_directive: Option<String>,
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
    pub hold_tx_freq: bool,
    pub auto_seq: bool,
    pub qso_started_utc: Option<DateTime<Utc>>,
    pub logged_current_dx: bool,
    /// Completed TX attempts on the current QSO step (resets on step change / reply / new QSO).
    pub step_attempts: u32,
    /// RR73 / 73 sends to the current DX: a station repeating itself stops being answered.
    pub final_sends: u32,
    /// Max TX attempts on any single QSO step before halting and moving on (`0` = unlimited).
    pub max_step_attempts: u32,
    /// Unfinished exchanges by (call, band). Outlives the current target.
    exchanges: HashMap<(String, &'static str), Exchange>,
}

impl QsoSequencer {
    pub fn new(my_call: String, my_grid: String, rx_freq_hz: f32, tx_freq_hz: f32) -> Self {
        let mut s = Self {
            my_call,
            my_grid,
            cq_directive: None,
            dx_call: String::new(),
            dx_grid: String::new(),
            rst_sent: -10,
            rst_rcvd: None,
            stage: QsoStage::Idle,
            active_tx: TxSlot::Tx6,
            tx_messages: Default::default(),
            tx_enabled: false,
            tx_even: true,
            tx_freq_hz: tx_freq_hz.clamp(200.0, 2800.0),
            rx_freq_hz: rx_freq_hz.clamp(200.0, 2800.0),
            hold_tx_freq: false,
            auto_seq: true,
            qso_started_utc: None,
            logged_current_dx: false,
            step_attempts: 0,
            final_sends: 0,
            max_step_attempts: 3,
            exchanges: HashMap::new(),
        };
        s.rebuild_messages();
        s
    }

    fn exchange(&mut self, call: &str, dial_freq_hz: u64) -> &mut Exchange {
        self.exchanges.retain(|_, e| e.touched.elapsed() < EXCHANGE_MEMORY);
        let e = self
            .exchanges
            .entry((call.to_ascii_uppercase(), freq_to_band(dial_freq_hz)))
            .or_insert_with(|| Exchange {
                rcvd: None,
                sent: None,
                grid: String::new(),
                started: Utc::now(),
                touched: Instant::now(),
            });
        e.touched = Instant::now();
        e
    }

    /// Keep what a station tells us, even while we are busy with someone else.
    pub fn remember_received(&mut self, call: &str, payload: &DirectedPayload, dial_freq_hz: u64) {
        match payload {
            DirectedPayload::Report(r) | DirectedPayload::RReport(r) => {
                self.exchange(call, dial_freq_hz).rcvd = Some(*r);
            }
            DirectedPayload::Grid(g) => self.exchange(call, dial_freq_hz).grid = g.clone(),
            _ => {}
        }
    }

    /// Our report to `call` has gone out in full.
    pub fn note_report_sent(&mut self, call: &str, report: i32, dial_freq_hz: u64) {
        let grid = if self.dx_call.eq_ignore_ascii_case(call) { self.dx_grid.clone() } else { String::new() };
        let e = self.exchange(call, dial_freq_hz);
        e.sent = Some(report);
        if !grid.is_empty() {
            e.grid = grid;
        }
    }

    pub fn rebuild_messages(&mut self) {
        let dx = if self.dx_call.is_empty() {
            "DXCALL"
        } else {
            self.dx_call.as_str()
        };
        let my = self.my_call.as_str();
        let grid = self.my_grid.as_str();
        let rpt = format_snr(self.rst_sent);

        self.tx_messages[0] = format!("{dx} {my} {grid}");
        self.tx_messages[1] = format!("{dx} {my} {rpt}");
        self.tx_messages[2] = format!("{dx} {my} R{rpt}");
        self.tx_messages[3] = format!("{dx} {my} RR73");
        self.tx_messages[4] = format!("{dx} {my} 73");
        self.tx_messages[5] = match &self.cq_directive {
            // A compound call is sent in full only as a bare CQ.
            _ if ft8_queue_engine::is_compound(my) => format!("CQ {my}"),
            Some(dir) if !dir.is_empty() => format!("CQ {dir} {my} {grid}"),
            _ => format!("CQ {my} {grid}"),
        };
    }

    pub fn current_tx_message(&self) -> &str {
        &self.tx_messages[self.active_tx.index()]
    }

    /// Initiate a reply to a heard CQ (from user click/Enter or FT8 queue auto-reply).
    pub fn start_reply_to_cq(
        &mut self,
        dx_call: &str,
        dx_grid: Option<&str>,
        snr_db: i32,
        rx_freq_hz: f32,
        dx_was_even: bool,
    ) {
        self.dx_call = dx_call.to_ascii_uppercase();
        self.dx_grid = dx_grid.unwrap_or("").to_ascii_uppercase();
        self.rst_sent = snr_db;
        self.rst_rcvd = None;
        self.rx_freq_hz = rx_freq_hz.clamp(200.0, 2800.0);
        if !self.hold_tx_freq {
            self.tx_freq_hz = self.rx_freq_hz;
        }
        self.tx_even = !dx_was_even;
        self.active_tx = TxSlot::Tx1;
        self.stage = QsoStage::Calling;
        self.tx_enabled = true;
        self.qso_started_utc = Some(Utc::now());
        self.logged_current_dx = false;
        self.step_attempts = 0;
        self.final_sends = 0;
        self.rebuild_messages();
    }

    /// Operator explicitly selected a directed message addressed to `my_call`
    /// (e.g. `N0TRG KD8OBA RRR` after having moved on). Switches DX to `from`,
    /// sets the matching next TX slot (`Tx2`..`Tx5`) and stage, and enables TX
    /// on the opposite slot parity.
    pub fn start_reply_to_directed(
        &mut self,
        from: &str,
        payload: &DirectedPayload,
        snr_db: i32,
        rx_freq_hz: f32,
        dx_was_even: bool,
        already_logged: bool,
        dial_freq_hz: u64,
        mode: Mode,
    ) -> Option<AdifRecord> {
        let from_up = from.to_ascii_uppercase();
        let is_same_dx = self.dx_call.eq_ignore_ascii_case(&from_up);
        if !is_same_dx {
            self.dx_call = from_up;
            self.dx_grid.clear();
            self.rst_rcvd = None;
            self.qso_started_utc = Some(Utc::now());
            self.logged_current_dx = already_logged;
        } else if already_logged {
            self.logged_current_dx = true;
        }
        let is_final = matches!(
            payload,
            DirectedPayload::Rr73 | DirectedPayload::Rrr | DirectedPayload::SeventyThree
        );
        // A closing message is not a reason to change the report we are on record as sending.
        if !(is_same_dx && is_final) {
            self.rst_sent = snr_db;
        }
        self.remember_received(from, payload, dial_freq_hz);
        self.rx_freq_hz = rx_freq_hz.clamp(200.0, 2800.0);
        if !self.hold_tx_freq {
            self.tx_freq_hz = self.rx_freq_hz;
        }
        self.tx_even = !dx_was_even;
        self.tx_enabled = true;
        self.step_attempts = 0;
        self.final_sends = 0;

        let mut completed = None;
        match payload {
            DirectedPayload::Grid(g) => {
                self.dx_grid = g.clone();
                self.active_tx = TxSlot::Tx2;
                self.stage = QsoStage::ReportSent;
            }
            DirectedPayload::Report(r) => {
                self.rst_rcvd = Some(*r);
                self.active_tx = TxSlot::Tx3;
                self.stage = QsoStage::RReportSent;
            }
            DirectedPayload::RReport(r) => {
                self.rst_rcvd = Some(*r);
                self.active_tx = TxSlot::Tx4;
                self.stage = QsoStage::Rr73Sent;
            }
            DirectedPayload::Rr73 | DirectedPayload::Rrr | DirectedPayload::SeventyThree => {
                // Transmit final 73 once; on_tx_slot_completed() disables TX after Tx5.
                // The operator picked their final message: that's the log trigger.
                self.active_tx = TxSlot::Tx5;
                self.stage = QsoStage::Completed;
                completed = self.build_adif_once(dial_freq_hz, mode);
            }
            DirectedPayload::Other(_) => {
                self.active_tx = TxSlot::Tx1;
                self.stage = QsoStage::Calling;
            }
        }
        self.rebuild_messages();
        completed
    }

    /// Start calling CQ on the current TX parity.
    pub fn start_cq(&mut self, directive: Option<String>) {
        self.cq_directive = directive.map(|d| d.to_ascii_uppercase());
        self.dx_call.clear();
        self.dx_grid.clear();
        self.rst_rcvd = None;
        self.active_tx = TxSlot::Tx6;
        self.stage = QsoStage::CallingCq;
        self.tx_enabled = true;
        self.qso_started_utc = None;
        self.logged_current_dx = false;
        self.step_attempts = 0;
        self.final_sends = 0;
        self.rebuild_messages();
    }

    pub fn halt_tx(&mut self) {
        self.tx_enabled = false;
    }

    pub fn clear_dx(&mut self) {
        self.dx_call.clear();
        self.dx_grid.clear();
        self.rst_rcvd = None;
        self.stage = QsoStage::Idle;
        self.qso_started_utc = None;
        self.logged_current_dx = false;
        self.step_attempts = 0;
        self.final_sends = 0;
        self.rebuild_messages();
    }

    /// Process a decoded message directed to `my_call`.
    /// Returns `Some(AdifRecord)` when the QSO completes and should be logged.
    pub fn on_directed_to_me(
        &mut self,
        from: &str,
        payload: &DirectedPayload,
        snr_db: i32,
        rx_freq_hz: f32,
        dx_was_even: bool,
        dial_freq_hz: u64,
        mode: Mode,
    ) -> Option<AdifRecord> {
        if !self.auto_seq {
            return None;
        }
        let from_up = from.to_ascii_uppercase();
        if from_up == self.my_call {
            return None;
        }

        self.remember_received(&from_up, payload, dial_freq_hz);

        // If we aren't locked on another DX, or this is a new caller answering our CQ / callback
        let is_current_dx = self.dx_call.eq_ignore_ascii_case(&from_up);
        if !is_current_dx && !self.dx_call.is_empty() && self.stage != QsoStage::CallingCq && self.stage != QsoStage::Idle && self.stage != QsoStage::Completed {
            // Busy with someone else
            return None;
        }

        // A closing message (RR73 / RRR / 73) only counts when we are actually in an
        // exchange with that station; otherwise it is stray and must not log or
        // hijack the sequencer (the app may still owe the sender a courtesy 73).
        let is_final = matches!(
            payload,
            DirectedPayload::Rr73 | DirectedPayload::Rrr | DirectedPayload::SeventyThree
        );
        let in_exchange = is_current_dx
            && matches!(
                self.stage,
                QsoStage::Calling
                    | QsoStage::ReportSent
                    | QsoStage::RReportSent
                    | QsoStage::Rr73Sent
                    | QsoStage::Completed
            );
        if is_final && !in_exchange {
            return None;
        }

        if !is_current_dx {
            self.final_sends = 0;
            self.step_attempts = 0;
            self.dx_call = from_up.clone();
            self.dx_grid.clear();
            self.rst_rcvd = None;
            self.qso_started_utc = Some(Utc::now());
            self.logged_current_dx = false;
        }

        // Acknowledgements answer a report already sent; only an opening gets a new one.
        if !is_final && !matches!(payload, DirectedPayload::RReport(_)) {
            self.rst_sent = snr_db;
        }
        self.rx_freq_hz = rx_freq_hz.clamp(200.0, 2800.0);
        if !self.hold_tx_freq {
            self.tx_freq_hz = self.rx_freq_hz;
        }
        self.tx_even = !dx_was_even;

        let step_before = self.active_tx;
        let mut completed = None;
        match payload {
            DirectedPayload::Grid(g) => {
                self.dx_grid = g.clone();
                self.active_tx = TxSlot::Tx2;
                self.stage = QsoStage::ReportSent;
                self.tx_enabled = true;
            }
            DirectedPayload::Report(r) => {
                self.rst_rcvd = Some(*r);
                self.active_tx = TxSlot::Tx3;
                self.stage = QsoStage::RReportSent;
                self.tx_enabled = true;
            }
            DirectedPayload::RReport(r) => {
                self.rst_rcvd = Some(*r);
                self.active_tx = TxSlot::Tx4;
                // Not a final: we answer RR73 and wait for their closing 73 to log.
                self.stage = QsoStage::Rr73Sent;
                self.tx_enabled = true;
            }
            DirectedPayload::Rr73 | DirectedPayload::Rrr => {
                self.active_tx = TxSlot::Tx5;
                self.stage = QsoStage::Completed;
                self.tx_enabled = true; // transmit final 73 once, then stop
                completed = self.build_exchanged_adif(dial_freq_hz, mode);
            }
            DirectedPayload::SeventyThree => {
                self.stage = QsoStage::Completed;
                self.tx_enabled = false;
                completed = self.build_exchanged_adif(dial_freq_hz, mode);
            }
            DirectedPayload::Other(_) => {}
        }
        // Attempts restart only when the exchange advances, not when they repeat themselves.
        if self.active_tx != step_before {
            self.step_attempts = 0;
        }
        if self.final_sends >= MAX_FINAL_SENDS && matches!(self.active_tx, TxSlot::Tx4 | TxSlot::Tx5) {
            self.tx_enabled = false;
        }

        self.rebuild_messages();
        completed
    }

    /// Called right after a TX slot finishes transmitting.
    ///
    /// Only counts the attempt: giving up waits for the reply slot (see [`Self::give_up_if_exhausted`]).
    pub fn on_tx_slot_completed(&mut self) {
        if self.active_tx == TxSlot::Tx5 && self.stage == QsoStage::Completed {
            // Sent final 73 -> stop TX
            self.final_sends += 1;
            self.tx_enabled = false;
            self.step_attempts = 0;
            return;
        }
        if self.active_tx == TxSlot::Tx4 && self.stage == QsoStage::Rr73Sent {
            // Sent RR73 -> stop TX after sending RR73 (if they don't ask again)
            self.final_sends += 1;
            self.tx_enabled = false;
            self.stage = QsoStage::Completed;
            self.step_attempts = 0;
            return;
        }
        if matches!(
            self.stage,
            QsoStage::Calling | QsoStage::ReportSent | QsoStage::RReportSent
        ) {
            self.step_attempts += 1;
        }
    }

    /// The current step has used all its TX turns (no more may be sent).
    pub fn attempts_exhausted(&self) -> bool {
        self.max_step_attempts > 0
            && self.step_attempts >= self.max_step_attempts
            && matches!(
                self.stage,
                QsoStage::Calling | QsoStage::ReportSent | QsoStage::RReportSent
            )
    }

    /// Once the last reply slot has passed with no answer: halt TX, clear the DX and say why.
    pub fn give_up_if_exhausted(&mut self) -> Option<String> {
        if !self.attempts_exhausted() {
            return None;
        }
        let reason = format!(
            "{} no reply after {} attempts on {} — moving on",
            self.dx_call,
            self.step_attempts,
            self.active_tx.label()
        );
        self.tx_enabled = false;
        self.clear_dx();
        Some(reason)
    }

    /// Log now if both reports have been exchanged (we hold theirs and have sent ours).
    /// Used when our RR73 goes out: the QSO is complete even if they never send a 73.
    pub fn log_if_reports_exchanged(&mut self, dial_freq_hz: u64, mode: Mode) -> Option<AdifRecord> {
        self.build_exchanged_adif(dial_freq_hz, mode)
    }

    /// Log only a contact in which we hold their report, now or from earlier.
    fn build_exchanged_adif(&mut self, dial_freq_hz: u64, mode: Mode) -> Option<AdifRecord> {
        let known = self.rst_rcvd.is_some()
            || self.remembered(dial_freq_hz).is_some_and(|e| e.rcvd.is_some());
        if !known {
            return None;
        }
        self.build_adif_once(dial_freq_hz, mode)
    }

    fn remembered(&self, dial_freq_hz: u64) -> Option<&Exchange> {
        self.exchanges
            .get(&(self.dx_call.to_ascii_uppercase(), freq_to_band(dial_freq_hz)))
            .filter(|e| e.touched.elapsed() < EXCHANGE_MEMORY)
    }

    fn build_adif_once(&mut self, dial_freq_hz: u64, mode: Mode) -> Option<AdifRecord> {
        if self.logged_current_dx || self.dx_call.is_empty() {
            return None;
        }
        self.logged_current_dx = true;
        // Fill in whatever was exchanged before we last moved on from this station.
        let past = self.remembered(dial_freq_hz).cloned();
        self.exchanges
            .remove(&(self.dx_call.to_ascii_uppercase(), freq_to_band(dial_freq_hz)));
        if let Some(p) = &past {
            self.rst_rcvd = self.rst_rcvd.or(p.rcvd);
            if self.dx_grid.is_empty() {
                self.dx_grid = p.grid.clone();
            }
        }
        let now = Utc::now();
        let start = self.qso_started_utc.unwrap_or(now);
        let start = past.as_ref().map_or(start, |p| start.min(p.started));
        let total_hz = dial_freq_hz + self.tx_freq_hz.round() as u64;
        let rst_sent = format_snr(past.and_then(|p| p.sent).unwrap_or(self.rst_sent));
        // Never invent a report we did not receive: leave RST_RCVD empty.
        let rst_rcvd = self.rst_rcvd.map(format_snr).unwrap_or_default();
        let shown_rcvd = if rst_rcvd.is_empty() { "--" } else { rst_rcvd.as_str() };
        let comment = format!("Sent: {rst_sent} Rcvd: {shown_rcvd} | F8NT");
        Some(AdifRecord {
            my_sig: String::new(),
            my_sig_info: String::new(),
            operator: String::new(),
            extra: Vec::new(),
            call: self.dx_call.clone(),
            grid: self.dx_grid.clone(),
            mode: mode_name(mode).to_string(),
            band: freq_to_band(dial_freq_hz).to_string(),
            freq_mhz: format!("{:.6}", total_hz as f64 / 1_000_000.0),
            rst_sent,
            rst_rcvd,
            qso_date: start.format("%Y%m%d").to_string(),
            time_on: start.format("%H%M%S").to_string(),
            time_off: now.format("%H%M%S").to_string(),
            station_callsign: self.my_call.clone(),
            my_gridsquare: self.my_grid.clone(),
            comment,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_various_ft8_messages() {
        assert_eq!(
            parse_ft8_message("CQ K1ABC FN42"),
            ParsedMessage::Cq {
                directive: None,
                call: "K1ABC".into(),
                grid: Some("FN42".into()),
            }
        );
        assert_eq!(
            parse_ft8_message("CQ DX JA1XYZ PM95"),
            ParsedMessage::Cq {
                directive: Some("DX".into()),
                call: "JA1XYZ".into(),
                grid: Some("PM95".into()),
            }
        );
        assert_eq!(
            parse_ft8_message("W1AW K1ABC -12"),
            ParsedMessage::Directed {
                to: "W1AW".into(),
                from: "K1ABC".into(),
                payload: DirectedPayload::Report(-12),
            }
        );
        assert_eq!(
            parse_ft8_message("W1AW K1ABC R+03"),
            ParsedMessage::Directed {
                to: "W1AW".into(),
                from: "K1ABC".into(),
                payload: DirectedPayload::RReport(3),
            }
        );
        assert_eq!(
            parse_ft8_message("W1AW K1ABC RR73"),
            ParsedMessage::Directed {
                to: "W1AW".into(),
                from: "K1ABC".into(),
                payload: DirectedPayload::Rr73,
            }
        );
    }

    #[test]
    fn full_auto_qso_sequence_logs_adif() {
        let mut seq = QsoSequencer::new("W1AW".into(), "FN31".into(), 1500.0, 1500.0);
        seq.start_reply_to_cq("K1ABC", Some("FN42"), -8, 1200.0, true);
        assert!(!seq.tx_even);
        assert_eq!(seq.current_tx_message(), "K1ABC W1AW FN31");

        // DX sends report
        let r1 = seq.on_directed_to_me(
            "K1ABC",
            &DirectedPayload::Report(-11),
            -7,
            1200.0,
            true,
            14_074_000,
            Mode::Ft8,
        );
        assert!(r1.is_none());
        assert_eq!(seq.current_tx_message(), "K1ABC W1AW R-07");

        // DX sends RR73 -> we send 73 and log QSO!
        let r2 = seq.on_directed_to_me(
            "K1ABC",
            &DirectedPayload::Rr73,
            -6,
            1200.0,
            true,
            14_074_000,
            Mode::Ft8,
        );
        let adif = r2.expect("QSO should be logged on RR73");
        assert_eq!(adif.call, "K1ABC");
        assert_eq!(adif.band, "20M");
        assert_eq!(adif.rst_rcvd, "-11");
        assert!(adif.comment.starts_with("Sent: ") && adif.comment.contains(" Rcvd: -11") && adif.comment.ends_with("| F8NT"), "{}", adif.comment);
        assert_eq!(seq.current_tx_message(), "K1ABC W1AW 73");
    }

    #[test]
    fn final_only_logs_in_an_exchange_and_never_invents_a_report() {
        let mk = || QsoSequencer::new("W1AW".into(), "FN31".into(), 1500.0, 1500.0);
        let on = |s: &mut QsoSequencer, p: DirectedPayload| {
            s.on_directed_to_me("K1ABC", &p, -5, 1000.0, true, 14_074_000, Mode::Ft8)
        };
        // Idle: strangers' finals are ignored, and R-reports don't log either.
        for p in [DirectedPayload::SeventyThree, DirectedPayload::Rr73, DirectedPayload::Rrr] {
            let mut s = mk();
            assert!(on(&mut s, p).is_none());
            assert!(s.dx_call.is_empty());
        }
        let mut s = mk();
        assert!(on(&mut s, DirectedPayload::RReport(-9)).is_none());
        // ...but their closing 73 after our RR73 does, with their report.
        let rec = on(&mut s, DirectedPayload::SeventyThree).expect("logs on 73");
        assert_eq!(rec.rst_rcvd, "-09");
        // No report from them: a closing message alone is not a contact.
        let mut s = mk();
        s.start_reply_to_cq("K1ABC", None, -8, 1200.0, true);
        assert!(on(&mut s, DirectedPayload::Rr73).is_none());
        // The operator can still log it, with RST_RCVD empty rather than a made-up -10.
        let rec = s
            .start_reply_to_directed("K1ABC", &DirectedPayload::Rr73, -9, 1000.0, true, false, 14_074_000, Mode::Ft8)
            .expect("logs on the operator's selection");
        assert_eq!(rec.rst_rcvd, "");
        assert!(rec.comment.contains("Rcvd: --"), "{}", rec.comment);
        // Operator selects their RRR (Enter path): that final is the log trigger.
        let mut s = mk();
        let rec = s.start_reply_to_directed(
            "K1ABC", &DirectedPayload::Rrr, -9, 1000.0, true, false, 14_074_000, Mode::Ft8,
        );
        assert!(rec.is_some());
        // Already logged today: selecting it again doesn't duplicate.
        let mut s = mk();
        let rec = s.start_reply_to_directed(
            "K1ABC", &DirectedPayload::Rrr, -9, 1000.0, true, true, 14_074_000, Mode::Ft8,
        );
        assert!(rec.is_none());
    }

    #[test]
    fn logs_when_rr73_is_sent_after_their_r_report() {
        let mut s = QsoSequencer::new("W1AW".into(), "FN31".into(), 1500.0, 1500.0);
        // Their R-report arrives; nothing logged yet.
        assert!(s
            .on_directed_to_me("K1ABC", &DirectedPayload::RReport(-9), -5, 1000.0, true, 14_074_000, Mode::Ft8)
            .is_none());
        // Our RR73 goes out: reports exchanged both ways, so log without waiting for a 73.
        let rec = s.log_if_reports_exchanged(14_074_000, Mode::Ft8).expect("logs at RR73");
        assert_eq!(rec.rst_rcvd, "-09");
        // Their late 73 must not duplicate it.
        assert!(s
            .on_directed_to_me("K1ABC", &DirectedPayload::SeventyThree, -5, 1000.0, true, 14_074_000, Mode::Ft8)
            .is_none());
        // No report received: do not log here.
        let mut s = QsoSequencer::new("W1AW".into(), "FN31".into(), 1500.0, 1500.0);
        s.start_reply_to_cq("K1ABC", None, -8, 1200.0, true);
        assert!(s.log_if_reports_exchanged(14_074_000, Mode::Ft8).is_none());
    }

    #[test]
    fn start_reply_to_directed_picks_matching_tx_slot() {
        let mut seq = QsoSequencer::new("N0TRG".into(), "EM28".into(), 1500.0, 1500.0);

        // Selecting "N0TRG KD8OBA RRR" jumps straight to Tx5 (73) and stops after one TX
        seq.start_reply_to_directed("KD8OBA", &DirectedPayload::Rrr, -25, 200.0, false, true, 14_074_000, Mode::Ft8);
        assert_eq!(seq.dx_call, "KD8OBA");
        assert_eq!(seq.active_tx, TxSlot::Tx5);
        assert_eq!(seq.stage, QsoStage::Completed);
        assert!(seq.tx_enabled);
        assert!(seq.tx_even);
        assert_eq!(seq.current_tx_message(), "KD8OBA N0TRG 73");
        seq.on_tx_slot_completed();
        assert!(!seq.tx_enabled);

        // Selecting R-12 jumps to Tx4 (RR73)
        seq.start_reply_to_directed("KD8OBA", &DirectedPayload::RReport(-12), -20, 200.0, true, false, 14_074_000, Mode::Ft8);
        assert_eq!(seq.active_tx, TxSlot::Tx4);
        assert_eq!(seq.current_tx_message(), "KD8OBA N0TRG RR73");

        // Selecting -15 jumps to Tx3 (R-report)
        seq.start_reply_to_directed("KD8OBA", &DirectedPayload::Report(-15), -18, 200.0, false, false, 14_074_000, Mode::Ft8);
        assert_eq!(seq.active_tx, TxSlot::Tx3);
        assert_eq!(seq.current_tx_message(), "KD8OBA N0TRG R-18");

        // Selecting GRID jumps to Tx2 (report)
        seq.start_reply_to_directed("KD8OBA", &DirectedPayload::Grid("EN82".into()), -10, 200.0, true, false, 14_074_000, Mode::Ft8);
        assert_eq!(seq.active_tx, TxSlot::Tx2);
        assert_eq!(seq.current_tx_message(), "KD8OBA N0TRG -10");
    }

    #[test]
    fn moves_on_after_max_step_attempts_and_resets_on_step_advance() {
        let mut seq = QsoSequencer::new("N0TRG".into(), "EM28".into(), 1500.0, 1500.0);
        assert_eq!(seq.max_step_attempts, 3);
        seq.start_reply_to_cq("K1ABC", Some("FN42"), -10, 1400.0, true);

        // 2 attempts on Tx1 -> still calling
        seq.on_tx_slot_completed();
        seq.on_tx_slot_completed();
        assert!(seq.tx_enabled);
        assert_eq!(seq.step_attempts, 2);

        // Reply arrives -> advances to Tx3 and resets step_attempts to 0
        seq.on_directed_to_me("K1ABC", &DirectedPayload::Report(-12), -8, 1400.0, true, 14_074_000, Mode::Ft8);
        assert_eq!(seq.active_tx, TxSlot::Tx3);
        assert_eq!(seq.step_attempts, 0);

        // 3 unanswered attempts on Tx3 -> moves on (halts TX and clears DX)
        seq.on_tx_slot_completed();
        seq.on_tx_slot_completed();
        assert!(seq.give_up_if_exhausted().is_none());
        seq.on_tx_slot_completed();
        assert!(seq.attempts_exhausted() && !seq.dx_call.is_empty(), "waits for the reply slot");
        let reason = seq.give_up_if_exhausted().expect("should move on after 3 attempts");
        assert!(reason.contains("K1ABC") && reason.contains("Tx3"));
        assert!(!seq.tx_enabled);
        assert!(seq.dx_call.is_empty());
        assert_eq!(seq.stage, QsoStage::Idle);
    }
}
