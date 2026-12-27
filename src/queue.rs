//! FT8 Call Queue engine (feature parity with `ft8-call-queue`):
//! - Per-band / per-mode queues (`20M/FT8`, `40M/FT8`, `ANY/ANY` wildcards)
//! - CQ priority levers (weighted directives e.g. DX=50, POTA=30)
//! - Recent CQs tracking with TTL & once-per-UTC-day worked-before dedupe
//! - Arm/Disarm auto-reply, Callback mode, TX-turn watchdog, Silence watchdog, Skip cooldown
//! - JSON state persistence

use crate::awards::{Award, Worked};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use chrono::Utc;
use serde::{Deserialize, Serialize};

use crate::band::{canon_band, canon_mode};

/// A wrapping-up QSO stops counting for the Final sort after this long.
const FINISHING_TTL_S: u64 = 120;

pub const PRIORITY_FRESH_S: u64 = 45;
pub const SKIP_IGNORE_S: u64 = 45;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct QueueKey {
    pub band: String,
    pub mode: String,
}

impl QueueKey {
    pub fn new(band: &str, mode: &str) -> Self {
        Self {
            band: canon_band(band),
            mode: canon_mode(mode),
        }
    }

    pub fn any() -> Self {
        Self {
            band: "ANY".to_string(),
            mode: "ANY".to_string(),
        }
    }

    pub fn label(&self) -> String {
        format!("{}/{}", self.band, self.mode)
    }

    /// True if a stored queue key matches the currently-tuned `(band, mode)`.
    pub fn matches(&self, cur_band: &str, cur_mode: &str) -> bool {
        let band_ok = self.band == "ANY" || self.band == cur_band;
        let mode_ok = self.mode == "ANY" || self.mode == cur_mode;
        band_ok && mode_ok
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QueueEntry {
    pub call: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub attempts: u32,
    /// Last SNR (dB) we heard from this station.
    #[serde(default)]
    pub last_snr: Option<i32>,
    /// Last known Maidenhead grid for this station.
    #[serde(default)]
    pub grid: Option<String>,
    /// Unix seconds when this station was last heard (or added).
    #[serde(default)]
    pub last_heard_unix: Option<u64>,
}

fn unix_now_s() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Display/selection order of the Call Queue pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum QueueSort {
    /// Insertion order within each band/mode list.
    #[default]
    Manual,
    CalledLow,
    CalledHigh,
    Loudest,
    Softest,
    Near,
    Far,
    /// Highest CQ-directive lever weight first (see `:lever`).
    Lever,
    /// Most recently heard first.
    HeardNewest,
    /// Longest since heard first.
    HeardOldest,
    /// Stations calling CQ, then those wrapping up a QSO (73 / RR73 / RRR / R-report).
    Finishing,
    /// Shuffled order, reshuffled after every pick.
    Random,
    /// Stations that would advance an award on this band first.
    Wanted,
}

impl QueueSort {
    pub const ALL: [QueueSort; 13] = [
        QueueSort::Manual,
        QueueSort::CalledLow,
        QueueSort::CalledHigh,
        QueueSort::Loudest,
        QueueSort::Softest,
        QueueSort::Near,
        QueueSort::Far,
        QueueSort::Lever,
        QueueSort::HeardNewest,
        QueueSort::HeardOldest,
        QueueSort::Finishing,
        QueueSort::Random,
        QueueSort::Wanted,
    ];

    pub fn label(self) -> &'static str {
        match self {
            QueueSort::Manual => "Manual",
            QueueSort::CalledLow => "Called\u{2191}",
            QueueSort::CalledHigh => "Called\u{2193}",
            QueueSort::Loudest => "Loud",
            QueueSort::Softest => "Soft",
            QueueSort::Near => "Near",
            QueueSort::Far => "Far",
            QueueSort::Lever => "Lever",
            QueueSort::HeardNewest => "Recent",
            QueueSort::HeardOldest => "Oldest",
            QueueSort::Finishing => "Final",
            QueueSort::Random => "Random",
            QueueSort::Wanted => "Wanted",
        }
    }

    /// One-line explanation shown in the sort window.
    pub fn describe(self) -> &'static str {
        match self {
            QueueSort::Manual => "your own order",
            QueueSort::CalledLow => "fewest calls first",
            QueueSort::CalledHigh => "most calls first",
            QueueSort::Loudest => "strongest signal first",
            QueueSort::Softest => "weakest signal first",
            QueueSort::Near => "nearest first",
            QueueSort::Far => "farthest first",
            QueueSort::Lever => "CQ lever weight",
            QueueSort::HeardNewest => "last heard soonest",
            QueueSort::HeardOldest => "last heard longest ago",
            QueueSort::Finishing => "CQ, then QSOs wrapping up",
            QueueSort::Random => "shuffled after each pick",
            QueueSort::Wanted => "new for an award, this band",
        }
    }

    /// Digit key (`0`..`9`) that selects this sort in the Queue pane.
    pub fn from_digit(c: char) -> Option<Self> {
        c.to_digit(10).and_then(|d| Self::ALL.get(d as usize).copied())
    }

    /// Key shown for (and accepted by) the sort window: `0`..`9`, then `f` and `r`.
    pub fn key(self) -> char {
        match self {
            QueueSort::Finishing => 'f',
            QueueSort::Random => 'r',
            QueueSort::Wanted => 'w',
            _ => Self::ALL
                .iter()
                .position(|s| *s == self)
                .and_then(|i| char::from_digit(i as u32, 10))
                .unwrap_or('?'),
        }
    }

    pub fn from_key(c: char) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.key() == c)
    }

    /// Stable name stored in the config; `from_name` reads it back.
    pub fn name(self) -> &'static str {
        match self {
            QueueSort::Manual => "manual",
            QueueSort::CalledLow => "called-low",
            QueueSort::CalledHigh => "called-high",
            QueueSort::Loudest => "loud",
            QueueSort::Softest => "soft",
            QueueSort::Near => "near",
            QueueSort::Far => "far",
            QueueSort::Lever => "lever",
            QueueSort::HeardNewest => "recent",
            QueueSort::HeardOldest => "oldest",
            QueueSort::Finishing => "final",
            QueueSort::Random => "random",
            QueueSort::Wanted => "wanted",
        }
    }

    /// Read "final", "final+far" or "final far". `None` if any part is unknown.
    pub fn parse_order(s: &str) -> Option<(Self, Option<Self>)> {
        let mut parts = s.split(|c: char| c == '+' || c.is_whitespace()).filter(|p| !p.is_empty());
        let first = Self::from_name(parts.next()?)?;
        let then = match parts.next() {
            Some(p) => Some(Self::from_name(p)?),
            None => None,
        };
        parts.next().is_none().then_some((first, then))
    }

    pub fn from_name(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "manual" | "none" | "0" => Some(QueueSort::Manual),
            "called-low" | "calls-low" | "low" | "1" => Some(QueueSort::CalledLow),
            "called-high" | "calls-high" | "high" | "2" => Some(QueueSort::CalledHigh),
            "loud" | "loudest" | "3" => Some(QueueSort::Loudest),
            "soft" | "softest" | "4" => Some(QueueSort::Softest),
            "near" | "nearest" | "5" => Some(QueueSort::Near),
            "far" | "farthest" | "6" => Some(QueueSort::Far),
            "lever" | "levers" | "7" => Some(QueueSort::Lever),
            "recent" | "newest" | "soonest" | "8" => Some(QueueSort::HeardNewest),
            "oldest" | "longest" | "stale" | "9" => Some(QueueSort::HeardOldest),
            "final" | "finishing" | "f" => Some(QueueSort::Finishing),
            "random" | "shuffle" | "r" => Some(QueueSort::Random),
            "wanted" | "want" | "w" => Some(QueueSort::Wanted),
            _ => None,
        }
    }
}

/// Center of a 4- or 6-character Maidenhead grid as (lat, lon) degrees.
pub fn grid_to_latlon(grid: &str) -> Option<(f64, f64)> {
    let g: Vec<u8> = grid.trim().to_ascii_uppercase().bytes().collect();
    if g.len() < 4 || g.len() % 2 != 0 {
        return None;
    }
    let (f0, f1, s0, s1) = (g[0], g[1], g[2], g[3]);
    if !(b'A'..=b'R').contains(&f0)
        || !(b'A'..=b'R').contains(&f1)
        || !s0.is_ascii_digit()
        || !s1.is_ascii_digit()
    {
        return None;
    }
    let mut lon = (f0 - b'A') as f64 * 20.0 - 180.0 + (s0 - b'0') as f64 * 2.0;
    let mut lat = (f1 - b'A') as f64 * 10.0 - 90.0 + (s1 - b'0') as f64;
    if g.len() >= 6 && (b'A'..=b'X').contains(&g[4]) && (b'A'..=b'X').contains(&g[5]) {
        lon += (g[4] - b'A') as f64 * (2.0 / 24.0) + 1.0 / 24.0;
        lat += (g[5] - b'A') as f64 * (1.0 / 24.0) + 1.0 / 48.0;
    } else {
        lon += 1.0;
        lat += 0.5;
    }
    Some((lat, lon))
}

/// Great-circle distance in km between two Maidenhead grids.
pub fn grid_distance_km(a: &str, b: &str) -> Option<f64> {
    let (la1, lo1) = grid_to_latlon(a)?;
    let (la2, lo2) = grid_to_latlon(b)?;
    let (p1, p2) = (la1.to_radians(), la2.to_radians());
    let dphi = p2 - p1;
    let dl = (lo2 - lo1).to_radians();
    let h = (dphi / 2.0).sin().powi(2) + p1.cos() * p2.cos() * (dl / 2.0).sin().powi(2);
    Some(2.0 * 6371.0 * h.sqrt().asin())
}

#[derive(Debug, Clone)]
pub struct RecentCq {
    pub call: String,
    pub grid: Option<String>,
    pub directive: Option<String>,
    pub message: String,
    pub snr: i32,
    pub dt: f32,
    pub df: f32,
    pub band: String,
    pub mode: String,
    pub is_even: bool,
    pub last_seen: Instant,
    pub worked_today: bool,
}

/// Action recommended by the CallQueue to the App controller.
#[derive(Debug, Clone)]
pub enum QueueAction {
    /// Reply to a CQ (queued station or matching lever).
    ReplyToCq {
        cq: RecentCq,
        reason: String,
        key: Option<QueueKey>,
    },
    /// Halt current TX and optionally advance to next queued CQ.
    HaltAndRotate { reason: String },
}

#[derive(Debug, Serialize, Deserialize)]
struct PersistedState {
    version: u32,
    queues: BTreeMap<String, Vec<QueueEntry>>,
    levers: BTreeMap<String, i32>,
    worked_days: Vec<(String, String, String)>,
}

pub struct CallQueue {
    pub queues: BTreeMap<QueueKey, Vec<QueueEntry>>,
    pub levers: BTreeMap<String, i32>,
    pub recent_cqs: HashMap<String, RecentCq>,
    /// Worked-before today set: `(CALL, BAND, YYYY-MM-DD)`.
    pub worked_days: HashSet<(String, String, String)>,
    pub watch_bands: HashSet<String>,
    pub watch_modes: HashSet<String>,
    pub call_b4: bool,
    /// Sort order for the Call Queue pane (display/selection only).
    pub sort: QueueSort,
    /// Orders stations the first sort ties on. See [`CallQueue::set_sort`].
    pub then: Option<QueueSort>,
    /// Hide stations already logged today (UTC day) from the Recent CQs pane.
    pub hide_logged: bool,
    /// Under the Lever sort, also call CQs that match a lever without being queued.
    pub lever_unqueued: bool,
    /// For the Wanted sort: award priority, what is worked, and the band we are on.
    pub awards: Vec<Award>,
    pub worked_awards: Worked,
    pub band: String,
    /// Remove a queued call after this many calls without a QSO (0 = never).
    pub max_calls: u32,
    /// Remove a queued call not heard for this many seconds (0 = never).
    pub expire_s: u64,
    /// Set while the unheard timeout is being stepped through: it isn't applied yet.
    expire_changed: Option<Instant>,
    /// The same for the call limit.
    max_calls_changed: Option<Instant>,
    /// Our own grid, used for distance sorting.
    pub my_grid: String,

    pub armed: bool,
    /// Hunt mode: keep calling queued stations we have heard CQ (even if not fresh)
    /// instead of waiting for a new CQ trigger (pounce mode).
    pub hunt: bool,
    rng: u64,
    /// Order seed for the Random sort.
    shuffle_seed: u64,
    /// How close each station's last heard message was to the end of its QSO.
    finishing: HashMap<String, (u8, Instant)>,
    pub tx_turn_limit: u32,
    pub silence_timeout_s: u64,
    pub cq_ttl_s: u64,

    // Active hunt tracking
    pub active_call: Option<String>,
    pub active_key: Option<QueueKey>,
    pub active_tx_turns: u32,
    pub active_last_heard: Option<Instant>,
    pub active_heard_reply: bool,
    pub active_is_callback: bool,

    // Skip cooldown
    /// Recently skipped / given-up calls and when each may be picked again.
    skip_until: HashMap<String, Instant>,
    /// Whether the current pick has been counted against its queue entry yet.
    active_counted: bool,
}

/// How long a stepped removal rule must be left alone before it removes anything.
const RULE_HOLD: Duration = Duration::from_secs(3);

impl CallQueue {
    pub fn new(
        tx_turn_limit: u32,
        silence_timeout_s: u64,
        cq_ttl_s: u64,
        call_b4: bool,
        armed: bool,
    ) -> Self {
        Self {
            sort: QueueSort::Manual,
            then: None,
            hide_logged: false,
            lever_unqueued: false,
            awards: Award::parse_list(crate::awards::DEFAULT_AWARDS).unwrap_or_default(),
            worked_awards: Worked::default(),
            band: String::new(),
            max_calls: 0,
            expire_s: 0,
            expire_changed: None,
            max_calls_changed: None,
            my_grid: String::new(),
            queues: BTreeMap::new(),
            levers: BTreeMap::new(),
            recent_cqs: HashMap::new(),
            worked_days: HashSet::new(),
            watch_bands: HashSet::new(),
            watch_modes: HashSet::new(),
            call_b4,
            armed,
            hunt: false,
            rng: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos() as u64)
                .unwrap_or(0x9E37_79B9_7F4A_7C15)
                | 1,
            shuffle_seed: 0,
            finishing: HashMap::new(),
            tx_turn_limit,
            silence_timeout_s,
            cq_ttl_s,
            active_call: None,
            active_key: None,
            active_tx_turns: 0,
            active_last_heard: None,
            active_heard_reply: false,
            active_is_callback: false,
            skip_until: HashMap::new(),
            active_counted: false,
        }
    }

    pub fn set_watch_bands(&mut self, csv: Option<&str>) {
        self.watch_bands.clear();
        if let Some(s) = csv {
            for part in s.split(',') {
                let b = canon_band(part);
                if b != "ANY" {
                    self.watch_bands.insert(b);
                }
            }
        }
    }

    pub fn set_watch_modes(&mut self, csv: Option<&str>) {
        self.watch_modes.clear();
        if let Some(s) = csv {
            for part in s.split(',') {
                let m = canon_mode(part);
                if m != "ANY" {
                    self.watch_modes.insert(m);
                }
            }
        }
    }

    pub fn today_utc() -> String {
        Utc::now().format("%Y-%m-%d").to_string()
    }

    /// Retention presets (seconds) for the Recent CQs list; 0 = keep forever.
    pub const CQ_TTL_STEPS: [u64; 8] = [60, 120, 300, 600, 900, 1800, 3600, 0];

    /// Step the CQ retention to the next longer (`dir > 0`) or shorter preset.
    pub fn step_cq_ttl(&mut self, dir: i32) -> u64 {
        let steps = Self::CQ_TTL_STEPS;
        // Position of the current value in "duration" order (0 = unlimited is the longest).
        let rank = |v: u64| if v == 0 { u64::MAX } else { v };
        let cur = rank(self.cq_ttl_s);
        let idx = if dir > 0 {
            steps.iter().position(|s| rank(*s) > cur).unwrap_or(steps.len() - 1)
        } else {
            steps.iter().rposition(|s| rank(*s) < cur).unwrap_or(0)
        };
        self.cq_ttl_s = steps[idx];
        self.cq_ttl_s
    }

    pub fn mark_worked(&mut self, call: &str, band: &str, day: Option<&str>) {
        let c = call.trim().to_ascii_uppercase();
        let b = canon_band(band);
        let d = day
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .unwrap_or_else(Self::today_utc);
        self.worked_days.insert((c.clone(), b.clone(), d));
        if let Some(cq) = self.recent_cqs.get_mut(&c) {
            if cq.band == b {
                cq.worked_today = true;
            }
        }
        // Remove worked station from matching queue(s)
        for (k, list) in self.queues.iter_mut() {
            if k.band == "ANY" || k.band == b {
                list.retain(|e| e.call != c);
            }
        }
        self.queues.retain(|_, v| !v.is_empty());
        if self.active_call.as_deref() == Some(c.as_str()) {
            self.clear_active();
        }
    }

    pub fn was_worked_today(&self, call: &str, band: &str) -> bool {
        let c = call.trim().to_ascii_uppercase();
        let b = canon_band(band);
        let today = Self::today_utc();
        self.worked_days.contains(&(c, b, today))
    }

    pub fn add(&mut self, call: &str, note: &str, key: QueueKey) -> String {
        let c = call.trim().to_ascii_uppercase();
        if c.is_empty() {
            return "callsign required".into();
        }
        let list = self.queues.entry(key.clone()).or_default();
        if let Some(existing) = list.iter_mut().find(|e| e.call == c) {
            if !note.is_empty() {
                existing.note = note.to_string();
            }
            return format!("{c} already in {}", key.label());
        }
        let (last_snr, grid) = self
            .recent_cqs
            .get(&c)
            .map(|cq| (Some(cq.snr), cq.grid.clone()))
            .unwrap_or((None, None));
        let list = self.queues.entry(key.clone()).or_default();
        list.push(QueueEntry {
            call: c.clone(),
            note: note.to_string(),
            attempts: 0,
            last_snr,
            grid,
            last_heard_unix: Some(unix_now_s()),
        });
        if note.is_empty() {
            format!("queued {c} on {}", key.label())
        } else {
            format!("queued {c} on {} ({note})", key.label())
        }
    }

    pub fn remove(&mut self, call: &str, key: Option<QueueKey>) -> String {
        let c = call.trim().to_ascii_uppercase();
        let mut removed = 0usize;
        match key {
            Some(k) => {
                if let Some(list) = self.queues.get_mut(&k) {
                    let before = list.len();
                    list.retain(|e| e.call != c);
                    removed += before - list.len();
                }
            }
            None => {
                for list in self.queues.values_mut() {
                    let before = list.len();
                    list.retain(|e| e.call != c);
                    removed += before - list.len();
                }
            }
        }
        self.queues.retain(|_, v| !v.is_empty());
        if removed > 0 {
            if self.active_call.as_deref() == Some(c.as_str()) {
                self.clear_active();
            }
            format!("removed {c} ({removed})")
        } else {
            format!("{c} not found in queue")
        }
    }

    pub fn move_entry(&mut self, call: &str, delta: isize, key: Option<QueueKey>) -> String {
        let c = call.trim().to_ascii_uppercase();
        let keys: Vec<QueueKey> = match key {
            Some(k) => vec![k],
            None => self.queues.keys().cloned().collect(),
        };
        for k in keys {
            if let Some(list) = self.queues.get_mut(&k) {
                if let Some(idx) = list.iter().position(|e| e.call == c) {
                    let target = (idx as isize + delta).clamp(0, (list.len() - 1) as isize) as usize;
                    if target != idx {
                        let item = list.remove(idx);
                        list.insert(target, item);
                        return format!("moved {c} to #{} on {}", target + 1, k.label());
                    }
                    return format!("{c} already at edge on {}", k.label());
                }
            }
        }
        format!("{c} not found in queue")
    }

    pub fn clear(&mut self, key: Option<QueueKey>) -> String {
        match key {
            Some(k) => {
                let n = self.queues.remove(&k).map(|v| v.len()).unwrap_or(0);
                if self.active_key.as_ref() == Some(&k) {
                    self.clear_active();
                }
                format!("cleared {n} from {}", k.label())
            }
            None => {
                let n: usize = self.queues.values().map(|v| v.len()).sum();
                self.queues.clear();
                self.clear_active();
                format!("cleared {n}")
            }
        }
    }

    /// Drop every entry not added specifically for `band` (ANY included). Returns the calls.
    pub fn keep_only_band(&mut self, band: &str) -> Vec<String> {
        let b = canon_band(band);
        let mut gone = Vec::new();
        self.queues.retain(|k, list| {
            let keep = k.band == b;
            if !keep {
                gone.extend(list.iter().map(|e| format!("{} ({})", e.call, k.label())));
            }
            keep
        });
        self.clear_active();
        gone
    }

    pub fn set_lever(&mut self, directive: &str, weight: i32) -> String {
        let d = directive.trim().to_ascii_uppercase();
        if d.is_empty() {
            return "directive required".into();
        }
        self.levers.insert(d.clone(), weight);
        format!("CQ lever {d}={weight}")
    }

    pub fn remove_lever(&mut self, directive: &str) -> String {
        let d = directive.trim().to_ascii_uppercase();
        if self.levers.remove(&d).is_some() {
            format!("CQ lever removed {d}")
        } else {
            format!("no lever {d}")
        }
    }

    pub fn clear_active(&mut self) {
        self.active_call = None;
        self.active_key = None;
        self.active_tx_turns = 0;
        self.active_last_heard = None;
        self.active_heard_reply = false;
        self.active_is_callback = false;
    }

    /// Flat list of `(QueueKey, QueueEntry)` for TUI display & selection.
    pub fn flat_entries(&self) -> Vec<(QueueKey, QueueEntry)> {
        let mut out = Vec::new();
        for (k, list) in &self.queues {
            for e in list {
                out.push((k.clone(), e.clone()));
            }
        }
        // Stable sorts, so ordering by the second key and then the first leaves the
        // second deciding ties.
        if let Some(then) = self.then {
            self.order_by(then, &mut out);
        }
        self.order_by(self.sort, &mut out);
        out
    }

    /// Stations with unknown signal or distance always go last.
    fn order_by(&self, sort: QueueSort, out: &mut [(QueueKey, QueueEntry)]) {
        let dist = |e: &QueueEntry| -> Option<f64> { self.entry_distance_km(e) };
        match sort {
            QueueSort::Manual => {}
            QueueSort::CalledLow => out.sort_by_key(|(_, e)| e.attempts),
            QueueSort::CalledHigh => out.sort_by_key(|(_, e)| std::cmp::Reverse(e.attempts)),
            QueueSort::Loudest => out.sort_by_key(|(_, e)| std::cmp::Reverse(e.last_snr.unwrap_or(i32::MIN))),
            QueueSort::Softest => out.sort_by_key(|(_, e)| e.last_snr.unwrap_or(i32::MAX)),
            QueueSort::Near => out.sort_by(|(_, a), (_, b)| {
                dist(a).unwrap_or(f64::MAX).total_cmp(&dist(b).unwrap_or(f64::MAX))
            }),
            QueueSort::Lever => {
                out.sort_by_key(|(_, e)| std::cmp::Reverse(self.lever_weight_of(&e.call).unwrap_or(0)));
            }
            // Never-heard entries go last in both directions.
            QueueSort::HeardNewest => {
                out.sort_by_key(|(_, e)| std::cmp::Reverse(e.last_heard_unix.unwrap_or(0)));
            }
            QueueSort::HeardOldest => out.sort_by_key(|(_, e)| e.last_heard_unix.unwrap_or(u64::MAX)),
            QueueSort::Finishing => {
                out.sort_by_key(|(_, e)| std::cmp::Reverse(self.finishing_stage(&e.call)));
            }
            QueueSort::Random => out.sort_by_key(|(_, e)| self.shuffle_key(&e.call)),
            QueueSort::Wanted => {
                let today = Utc::now().format("%Y%m%d").to_string();
                out.sort_by_cached_key(|(k, e)| {
                    std::cmp::Reverse(self.worked_awards.score(
                        &self.awards,
                        &e.call,
                        self.entry_grid(e),
                        self.award_band(k),
                        &today,
                    ))
                });
            }
            QueueSort::Far => out.sort_by(|(_, a), (_, b)| {
                let (da, db) = (dist(a), dist(b));
                match (da, db) {
                    (Some(x), Some(y)) => y.total_cmp(&x),
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (None, None) => std::cmp::Ordering::Equal,
                }
            }),
        }
    }

    /// Choose the calling order. A second sort needs a first one to tie on, so Manual
    /// takes none, and repeating the first (or choosing Manual) means no second.
    pub fn set_sort(&mut self, sort: QueueSort, then: Option<QueueSort>) {
        self.sort = sort;
        self.then = then.filter(|t| sort != QueueSort::Manual && *t != QueueSort::Manual && *t != sort);
        if self.uses_sort(QueueSort::Random) {
            self.reshuffle();
        }
    }

    pub fn uses_sort(&self, sort: QueueSort) -> bool {
        self.sort == sort || self.then == Some(sort)
    }

    /// "Final" or "Final+Far", for titles and messages.
    pub fn sort_label(&self) -> String {
        match self.then {
            Some(t) => format!("{}+{}", self.sort.label(), t.label()),
            None => self.sort.label().to_string(),
        }
    }

    /// Config form of the order: "final" or "final+far".
    pub fn sort_name(&self) -> String {
        match self.then {
            Some(t) => format!("{}+{}", self.sort.name(), t.name()),
            None => self.sort.name().to_string(),
        }
    }

    fn entry_grid<'a>(&'a self, e: &'a QueueEntry) -> Option<&'a str> {
        e.grid.as_deref().or_else(|| self.recent_cqs.get(&e.call)?.grid.as_deref())
    }

    /// Needs are judged on the band we are on; an `ANY` entry has none of its own.
    fn award_band<'a>(&'a self, key: &'a QueueKey) -> &'a str {
        if self.band.is_empty() || self.band == "ANY" {
            &key.band
        } else {
            &self.band
        }
    }

    /// Mark for a queued station that is wanted: the highest-priority award it advances.
    pub fn wanted_tag(&self, key: &QueueKey, e: &QueueEntry) -> Option<&'static str> {
        let today = Utc::now().format("%Y%m%d").to_string();
        self.worked_awards
            .wanted(&self.awards, &e.call, self.entry_grid(e), self.award_band(key), &today)
            .first()
            .map(|a| a.tag())
    }

    /// Lever weight of `call`'s latest CQ directive, if it has one and a lever is set for it.
    pub fn lever_weight_of(&self, call: &str) -> Option<i32> {
        let dir = self.recent_cqs.get(call)?.directive.as_ref()?;
        self.levers.get(dir).copied()
    }

    /// Distance (km) from our grid to this entry, if both grids are known.
    pub fn entry_distance_km(&self, e: &QueueEntry) -> Option<f64> {
        e.grid
            .as_deref()
            .and_then(|g| grid_distance_km(&self.my_grid, g))
    }

    pub const MAX_CALLS_STEPS: [u32; 6] = [0, 1, 2, 3, 5, 10];
    pub const EXPIRE_STEPS_S: [u64; 8] = [0, 300, 600, 900, 1800, 3600, 7200, 21600];

    /// Cycle "remove after N calls" through its presets; returns the new value.
    pub fn cycle_max_calls(&mut self) -> u32 {
        let s = Self::MAX_CALLS_STEPS;
        let i = s.iter().position(|v| *v == self.max_calls).map(|i| i + 1).unwrap_or(0);
        self.max_calls = s[i % s.len()];
        self.max_calls_changed = Some(Instant::now());
        self.max_calls
    }

    /// Cycle "remove after unheard duration" through its presets; returns seconds.
    pub fn cycle_expire(&mut self) -> u64 {
        let s = Self::EXPIRE_STEPS_S;
        let i = s.iter().position(|v| *v == self.expire_s).map(|i| i + 1).unwrap_or(0);
        self.expire_s = s[i % s.len()];
        self.expire_changed = Some(Instant::now());
        self.expire_s
    }

    /// Drop queued calls that hit the call-count limit or have not been heard for
    /// `expire_s`. The active target is never removed mid-attempt.
    /// Returns a log line per removed callsign.
    pub fn prune_entries(&mut self, now_unix: u64) -> Vec<String> {
        if self.max_calls == 0 && self.expire_s == 0 {
            return Vec::new();
        }
        let active = self.active_call.clone();
        // Passing through a strict rule on the way to another must not remove anyone.
        for changed in [&mut self.expire_changed, &mut self.max_calls_changed] {
            if changed.is_some_and(|t| t.elapsed() >= RULE_HOLD) {
                *changed = None;
            }
        }
        let exp = if self.expire_changed.is_some() { 0 } else { self.expire_s };
        let max = if self.max_calls_changed.is_some() { 0 } else { self.max_calls };
        let mut removed = Vec::new();
        for (k, list) in self.queues.iter_mut() {
            list.retain_mut(|e| {
                if active.as_deref() == Some(e.call.as_str()) {
                    return true;
                }
                if max > 0 && e.attempts >= max {
                    removed.push(format!("{} removed from {} after {} calls", e.call, k.label(), e.attempts));
                    return false;
                }
                if exp > 0 {
                    let heard = *e.last_heard_unix.get_or_insert(now_unix);
                    if now_unix.saturating_sub(heard) > exp {
                        removed.push(format!(
                            "{} removed from {} (not heard for {}m)",
                            e.call,
                            k.label(),
                            exp / 60
                        ));
                        return false;
                    }
                }
                true
            });
        }
        self.queues.retain(|_, v| !v.is_empty());
        removed
    }

    /// Record the latest signal/grid heard from `call` on any queued entries.
    pub fn observe(&mut self, call: &str, snr: i32, grid: Option<&str>) {
        for list in self.queues.values_mut() {
            for e in list.iter_mut().filter(|e| e.call.eq_ignore_ascii_case(call)) {
                e.last_snr = Some(snr);
                e.last_heard_unix = Some(unix_now_s());
                if let Some(g) = grid {
                    e.grid = Some(g.to_string());
                }
            }
        }
    }

    /// Sorted recent CQs (newest first, pruned by TTL).
    pub fn sorted_recent_cqs(&self, now: Instant) -> Vec<RecentCq> {
        let mut v: Vec<RecentCq> = self
            .recent_cqs
            .values()
            .filter(|cq| {
                self.cq_ttl_s == 0
                    || now.saturating_duration_since(cq.last_seen).as_secs() <= self.cq_ttl_s
            })
            .cloned()
            .map(|mut cq| {
                // Worked-before is per UTC day; recompute so it resets at 00:00 UTC.
                cq.worked_today = self.was_worked_today(&cq.call, &cq.band);
                cq
            })
            .filter(|cq| !(self.hide_logged && cq.worked_today))
            .collect();
        v.sort_by(|a, b| b.last_seen.cmp(&a.last_seen));
        v
    }

    pub fn prune_expired_cqs(&mut self, now: Instant) {
        if self.cq_ttl_s == 0 {
            return;
        }
        let ttl = Duration::from_secs(self.cq_ttl_s);
        self.recent_cqs
            .retain(|_, cq| now.saturating_duration_since(cq.last_seen) <= ttl);
    }

    /// Switch pounce/hunt. Changing mode empties the roster so it rebuilds fresh
    /// (CQs only in pounce, every transmitting station in hunt). Returns true if changed.
    pub fn set_hunt(&mut self, hunt: bool) -> bool {
        if self.hunt == hunt {
            return false;
        }
        self.hunt = hunt;
        self.recent_cqs.clear();
        true
    }

    /// Forget every station heard (queues are kept); used when the band changes.
    pub fn clear_heard(&mut self) {
        self.recent_cqs.clear();
        self.finishing.clear();
    }

    /// Hunt mode: record any station heard transmitting (not only CQs) so it can be called.
    /// An existing CQ entry keeps its directive and message and just gets refreshed.
    #[allow(clippy::too_many_arguments)]
    pub fn on_decode_heard(
        &mut self,
        call: &str,
        grid: Option<String>,
        message: String,
        snr: i32,
        dt: f32,
        df: f32,
        band: &str,
        mode: &str,
        is_even: bool,
        now: Instant,
    ) {
        let c = call.to_ascii_uppercase();
        let b = canon_band(band);
        let m = canon_mode(mode);
        if let Some(e) = self.recent_cqs.get_mut(&c) {
            if e.band == b && e.mode == m {
                e.snr = snr;
                e.dt = dt;
                e.df = df;
                e.is_even = is_even;
                e.last_seen = now;
                if grid.is_some() {
                    e.grid = grid;
                }
                if self.active_call.as_deref() == Some(c.as_str()) {
                    self.active_last_heard = Some(now);
                }
                return;
            }
        }
        self.on_decode_cq(&c, grid, None, message, snr, dt, df, band, mode, is_even, now);
    }

    /// Record a decoded CQ and refresh `active_last_heard` if it's our active target.
    #[allow(clippy::too_many_arguments)]
    pub fn on_decode_cq(
        &mut self,
        call: &str,
        grid: Option<String>,
        directive: Option<String>,
        message: String,
        snr: i32,
        dt: f32,
        df: f32,
        band: &str,
        mode: &str,
        is_even: bool,
        now: Instant,
    ) {
        let c = call.to_ascii_uppercase();
        let b = canon_band(band);
        let m = canon_mode(mode);
        let worked_today = self.was_worked_today(&c, &b);

        if self.active_call.as_deref() == Some(c.as_str()) {
            self.active_last_heard = Some(now);
        }

        self.recent_cqs.insert(
            c.clone(),
            RecentCq {
                call: c,
                grid,
                directive,
                message,
                snr,
                dt,
                df,
                band: b,
                mode: m,
                is_even,
                last_seen: now,
                worked_today,
            },
        );
    }

    /// Notify queue that a station sent a message directed to us (callback / reply).
    pub fn on_directed_to_me(&mut self, from: &str, now: Instant) {
        let f = from.to_ascii_uppercase();
        if self.active_call.as_deref() == Some(f.as_str()) {
            self.active_heard_reply = true;
            self.active_last_heard = Some(now);
        } else {
            // Callback pickup!
            self.active_call = Some(f);
            self.active_key = None;
            self.active_tx_turns = 0;
            self.active_last_heard = Some(now);
            self.active_heard_reply = true;
            self.active_is_callback = true;
        }
    }

    /// Calling priority of the queue for the current band/mode: exactly the order the
    /// Call Queue pane shows (top first), so the active sort is also the calling order.
    pub fn priority_order(&self, cur_band: &str, cur_mode: &str) -> Vec<(String, QueueKey)> {
        let mut seen = HashSet::new();
        self.flat_entries()
            .into_iter()
            .filter(|(k, _)| k.matches(cur_band, cur_mode))
            .filter(|(_, e)| seen.insert(e.call.clone()))
            .map(|(k, e)| (e.call, k))
            .collect()
    }

    /// Draw a new order for the Random sort.
    pub fn reshuffle(&mut self) {
        self.shuffle_seed = self.next_rand();
    }

    /// Record how far along `call`'s QSO its latest message was (0 = not finishing).
    pub fn note_stage(&mut self, call: &str, stage: u8, now: Instant) {
        let c = call.to_ascii_uppercase();
        if stage == 0 {
            self.finishing.remove(&c);
        } else {
            self.finishing.insert(c, (stage, now));
        }
    }

    fn finishing_stage(&self, call: &str) -> u8 {
        self.finishing
            .get(call)
            .filter(|(_, at)| at.elapsed() <= Duration::from_secs(FINISHING_TTL_S))
            .map_or(0, |(s, _)| *s)
    }

    fn shuffle_key(&self, call: &str) -> u64 {
        // FNV-1a of the call mixed with the seed (splitmix64 finalizer).
        let mut x = call
            .bytes()
            .fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3))
            ^ self.shuffle_seed;
        x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        x ^ (x >> 31)
    }

    fn next_rand(&mut self) -> u64 {
        // xorshift64
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng = x;
        x
    }

    /// Score a candidate CQ: 100_000 - position in the displayed (sorted) queue, so the top
    /// entry is called first. In the Lever sort the score is lever weight first, then position,
    /// and with `lever_unqueued` CQs matching a lever are eligible even when not queued.
    pub fn score_cq(
        &self,
        cq: &RecentCq,
        cur_band: &str,
        cur_mode: &str,
    ) -> Option<(i64, String, Option<QueueKey>)> {
        let order = self.priority_order(cur_band, cur_mode);
        self.score_cq_ranked(cq, cur_band, cur_mode, &order)
    }

    fn score_cq_ranked(
        &self,
        cq: &RecentCq,
        cur_band: &str,
        cur_mode: &str,
        order: &[(String, QueueKey)],
    ) -> Option<(i64, String, Option<QueueKey>)> {
        // Watch filters
        if !self.watch_bands.is_empty() && !self.watch_bands.contains(cur_band) {
            return None;
        }
        if !self.watch_modes.is_empty() && !self.watch_modes.contains(cur_mode) {
            return None;
        }
        // Only match CQs heard on current band/mode
        if cq.band != cur_band || cq.mode != cur_mode {
            return None;
        }
        // B4 check
        if !self.call_b4 && self.was_worked_today(&cq.call, &cq.band) {
            return None;
        }
        // Skip cooldown check
        if self.skip_until.get(&cq.call).is_some_and(|until| Instant::now() < *until) {
            return None;
        }

        // Queue position: the order shown in the Call Queue pane (top = first). The active
        // sort, including the Lever sort, is the only thing that sets the priority.
        let idx = order.iter().position(|(c, _)| *c == cq.call);
        let weight = cq
            .directive
            .as_ref()
            .and_then(|d| self.levers.get(d))
            .copied();
        match (idx, self.sort) {
            (Some(i), QueueSort::Lever) => {
                // Lever weight first, then queue position.
                let w = weight.unwrap_or(0) as i64;
                let score = 1_000_000 + w * 1_000 - i.min(998) as i64;
                let k = &order[i].1;
                Some((score, format!("queue #{} ({} order, {})", i + 1, self.sort_label(), k.label()), Some(k.clone())))
            }
            (Some(i), _) => {
                let k = &order[i].1;
                Some((
                    100_000 - i as i64,
                    format!("queue #{} ({} order, {})", i + 1, self.sort_label(), k.label()),
                    Some(k.clone()),
                ))
            }
            // Not queued: only called under the Lever sort, and only if asked for.
            (None, QueueSort::Lever) if self.lever_unqueued => {
                let w = weight? as i64;
                let dir = cq.directive.as_deref().unwrap_or("");
                Some((1_000_000 + w * 1_000 - 999, format!("lever {dir}={w}"), None))
            }
            (None, _) => None,
        }
    }

    /// If armed and not busy, pick the highest-priority fresh CQ to auto-reply to.
    pub fn try_pick_next(
        &mut self,
        cur_band: &str,
        cur_mode: &str,
        is_busy: bool,
        now: Instant,
    ) -> Option<QueueAction> {
        if !self.armed || is_busy {
            return None;
        }
        self.prune_expired_cqs(now);

        let b = canon_band(cur_band);
        let m = canon_mode(cur_mode);
        let fresh = Duration::from_secs(PRIORITY_FRESH_S);

        let order = self.priority_order(&b, &m);
        let mut cands: Vec<(i64, RecentCq, String, Option<QueueKey>)> = Vec::new();
        for cq in self.recent_cqs.values() {
            let stale = now.saturating_duration_since(cq.last_seen) > fresh;
            if let Some((score, reason, key)) = self.score_cq_ranked(cq, &b, &m, &order) {
                // Pounce: only fresh CQs. Hunt: stale queued stations are also fair game.
                if stale && !(self.hunt && key.is_some()) {
                    continue;
                }
                let reason = if stale { format!("hunt: {reason}") } else { reason };
                cands.push((score, cq.clone(), reason, key));
            }
        }
        // The top-ranked eligible station wins.
        let (_, cq, reason, key) = cands.into_iter().max_by_key(|c| c.0)?;
        // Random sort: a fresh order is ready for the next pick.
        if self.uses_sort(QueueSort::Random) {
            self.reshuffle();
        }

        self.active_call = Some(cq.call.clone());
        self.active_key = key.clone();
        self.active_tx_turns = 0;
        // The silence timer runs from the pick: in Hunt the last decode can be minutes old.
        self.active_last_heard = Some(now);
        self.active_counted = false;
        self.active_heard_reply = false;
        self.active_is_callback = false;

        Some(QueueAction::ReplyToCq { cq, reason, key })
    }

    /// The current pick has actually gone on the air: count one call against its entry.
    pub fn count_call(&mut self, call: &str) {
        if self.active_counted || self.active_call.as_deref() != Some(call) {
            return;
        }
        self.active_counted = true;
        let Some(k) = self.active_key.as_ref() else { return };
        if let Some(e) = self.queues.get_mut(k).and_then(|l| l.iter_mut().find(|e| e.call == call)) {
            e.attempts += 1;
        }
    }

    /// Called after each TX cycle completes (callbacks and stations that replied are exempt).
    pub fn on_tx_turn_completed(&mut self) {
        if self.active_call.is_some() && !self.active_is_callback && !self.active_heard_reply {
            self.active_tx_turns += 1;
        }
    }

    /// The unanswered call has used all its TX turns (no more may be sent).
    pub fn turns_exhausted(&self) -> bool {
        self.active_call.is_some()
            && !self.active_is_callback
            && !self.active_heard_reply
            && self.tx_turn_limit > 0
            && self.active_tx_turns >= self.tx_turn_limit
    }

    /// TX-turn watchdog, applied once the last reply slot has passed.
    pub fn check_turn_limit(&mut self) -> Option<QueueAction> {
        let active = self.active_call.clone()?;
        if self.turns_exhausted() {
            let turns = self.active_tx_turns;
            self.set_skip_cooldown(&active);
            self.clear_active();
            return Some(QueueAction::HaltAndRotate {
                reason: format!("{active}: TX-turn watchdog ({turns} turns)"),
            });
        }
        None
    }

    /// Silence watchdog (hunt rotation hardening): drops active if unheard for `silence_timeout_s`.
    pub fn check_silence_watchdog(
        &mut self,
        transmitting: bool,
        now: Instant,
    ) -> Option<QueueAction> {
        if transmitting || self.silence_timeout_s == 0 {
            return None;
        }
        if self.active_heard_reply || self.active_is_callback {
            return None;
        }
        let active = self.active_call.clone()?;
        let last = self.active_last_heard?;
        if now.saturating_duration_since(last).as_secs() >= self.silence_timeout_s {
            self.set_skip_cooldown(&active);
            self.clear_active();
            return Some(QueueAction::HaltAndRotate {
                reason: format!("{active}: silence watchdog ({}s)", self.silence_timeout_s),
            });
        }
        None
    }

    /// Skip current active station and set cooldown so we don't immediately re-pick them.
    pub fn skip_active(&mut self) -> Option<String> {
        let active = self.active_call.clone()?;
        self.set_skip_cooldown(&active);
        self.clear_active();
        Some(active)
    }

    fn set_skip_cooldown(&mut self, call: &str) {
        let now = Instant::now();
        self.skip_until.retain(|_, until| *until > now);
        self.skip_until
            .insert(call.to_ascii_uppercase(), now + Duration::from_secs(SKIP_IGNORE_S));
    }

    pub fn save_state(&self, path: &Path) -> std::io::Result<()> {
        let mut qmap = BTreeMap::new();
        for (k, v) in &self.queues {
            qmap.insert(k.label(), v.clone());
        }
        let data = PersistedState {
            version: 5,
            queues: qmap,
            levers: self.levers.clone(),
            worked_days: self.worked_days.iter().cloned().collect(),
        };
        let json = serde_json::to_string_pretty(&data)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;
        crate::fsutil::write_atomic(path, json.as_bytes(), false)
    }

    pub fn load_state(&mut self, path: &Path) -> std::io::Result<usize> {
        if !path.exists() {
            return Ok(0);
        }
        let raw = fs::read_to_string(path)?;
        let data: PersistedState = serde_json::from_str(&raw)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        let mut count = 0usize;
        for (kstr, entries) in data.queues {
            let (b, m) = kstr.split_once('/').unwrap_or(("ANY", "ANY"));
            let key = QueueKey::new(b, m);
            count += entries.len();
            self.queues.insert(key, entries);
        }
        self.levers = data.levers;
        for wd in data.worked_days {
            self.worked_days.insert(wd);
        }
        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn prune_by_call_count_and_unheard_duration() {
        let mut q = CallQueue::new(3, 90, 600, false, false);
        let k = QueueKey::new("20m", "ft8");
        for c in ["AA1AA", "BB2BB", "CC3CC"] {
            q.add(c, "", k.clone());
        }
        assert!(q.prune_entries(unix_now_s()).is_empty()); // limits off
        q.max_calls = 2;
        q.queues.get_mut(&k).unwrap()[0].attempts = 2;
        q.active_call = Some("BB2BB".into());
        q.queues.get_mut(&k).unwrap()[1].attempts = 5; // active: kept mid-attempt
        let r = q.prune_entries(unix_now_s());
        assert_eq!(r.len(), 1, "{r:?}");
        assert!(r[0].starts_with("AA1AA"));
        q.active_call = None;
        q.max_calls = 0;
        q.expire_s = 600;
        let now = unix_now_s();
        q.queues.get_mut(&k).unwrap()[0].last_heard_unix = Some(now - 1200); // BB2BB stale
        let r = q.prune_entries(now);
        assert_eq!(r.len(), 1, "{r:?}");
        assert!(r[0].starts_with("BB2BB"));
        q.observe("CC3CC", -9, None);
        assert!(q.prune_entries(now + 300).is_empty());
        assert_eq!(q.prune_entries(now + 700).len(), 1);
        assert!(q.queues.is_empty());
        assert_eq!(q.cycle_max_calls(), 1);
        q.expire_s = 0;
        assert_eq!(q.cycle_expire(), 300);
    }

    #[test]
    fn cq_retention_steps_and_hide_logged() {
        let mut q = CallQueue::new(3, 90, 600, false, false);
        assert_eq!(q.step_cq_ttl(1), 900);
        assert_eq!(q.step_cq_ttl(-1), 600);
        assert_eq!(q.step_cq_ttl(-1), 300);
        q.cq_ttl_s = 3600;
        assert_eq!(q.step_cq_ttl(1), 0);
        assert_eq!(q.step_cq_ttl(1), 0);
        assert_eq!(q.step_cq_ttl(-1), 3600);
        q.cq_ttl_s = 60;
        assert_eq!(q.step_cq_ttl(-1), 60);

        let now = Instant::now();
        for c in ["K1ABC", "W2XYZ"] {
            q.on_decode_cq(c, Some("FN31".into()), Some("POTA".into()), format!("CQ POTA {c}"), -5, 0.0, 1000.0, "20M", "FT8", true, now);
        }
        q.mark_worked("K1ABC", "20M", None);
        q.cq_ttl_s = 600;
        assert_eq!(q.sorted_recent_cqs(now).len(), 2);
        q.hide_logged = true;
        let v = q.sorted_recent_cqs(now);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].call, "W2XYZ");
        // A mark from a previous UTC day does not hide today's CQ.
        let mut q2 = CallQueue::new(3, 90, 600, false, false);
        q2.hide_logged = true;
        q2.on_decode_cq("N9OLD", None, None, "CQ N9OLD".into(), -5, 0.0, 1000.0, "20M", "FT8", true, now);
        q2.mark_worked("N9OLD", "20M", Some("2000-01-01"));
        assert_eq!(q2.sorted_recent_cqs(now).len(), 1);
    }

    #[test]
    fn grid_distance_is_sane() {
        let d = grid_distance_km("FN31", "IO91").unwrap();
        assert!((5300.0..5700.0).contains(&d), "d={d}");
        assert!(grid_distance_km("FN31", "FN31").unwrap() < 1.0);
        assert!(grid_distance_km("bad", "FN31").is_none());
    }

    #[test]
    fn queue_sorts_by_attempts_signal_and_distance() {
        let mut q = CallQueue::new(3, 90, 600, false, true);
        q.my_grid = "FN31".into();
        let k = QueueKey::new("20m", "ft8");
        for c in ["AA1AA", "BB2BB", "CC3CC", "DD4DD"] {
            q.add(c, "", k.clone());
        }
        q.observe("AA1AA", -20, Some("IO91")); // far, soft
        q.observe("BB2BB", -5, Some("FN32")); // near, loud
        q.observe("CC3CC", -12, Some("DM79")); // mid
        q.queues.get_mut(&k).unwrap()[0].attempts = 3;
        q.queues.get_mut(&k).unwrap()[1].attempts = 1;
        let order = |q: &CallQueue| -> Vec<String> {
            q.flat_entries().into_iter().map(|(_, e)| e.call).collect()
        };
        q.sort = QueueSort::CalledLow;
        assert_eq!(order(&q)[3], "AA1AA");
        q.sort = QueueSort::CalledHigh;
        assert_eq!(order(&q)[0], "AA1AA");
        q.sort = QueueSort::Loudest;
        assert_eq!(order(&q), ["BB2BB", "CC3CC", "AA1AA", "DD4DD"]);
        q.sort = QueueSort::Softest;
        assert_eq!(order(&q), ["AA1AA", "CC3CC", "BB2BB", "DD4DD"]);
        q.sort = QueueSort::Near;
        assert_eq!(order(&q)[0], "BB2BB");
        assert_eq!(order(&q)[3], "DD4DD");
        q.sort = QueueSort::Far;
        assert_eq!(order(&q)[3], "DD4DD");
        assert_ne!(order(&q)[0], "BB2BB");
    }

    #[test]
    fn hunt_calls_stale_queued_cq_but_pounce_does_not() {
        let mut q = CallQueue::new(3, 90, 3600, false, true);
        q.add("K1ABC", "", QueueKey::any());
        let heard = Instant::now();
        q.on_decode_cq(
            "K1ABC", Some("FN42".into()), None, "CQ K1ABC FN42".into(),
            -8, 0.1, 1200.0, "20M", "FT8", true, heard,
        );
        let later = heard + Duration::from_secs(PRIORITY_FRESH_S + 60);
        assert!(q.try_pick_next("20M", "FT8", false, later).is_none());
        q.hunt = true;
        let act = q.try_pick_next("20M", "FT8", false, later).unwrap();
        match act {
            QueueAction::ReplyToCq { cq, reason, .. } => {
                assert_eq!(cq.call, "K1ABC");
                assert!(reason.starts_with("hunt:"));
            }
            _ => panic!("expected ReplyToCq"),
        }
    }

    fn heard_cq(q: &mut CallQueue, call: &str, grid: &str, now: Instant) {
        q.observe(call, -10, Some(grid));
        q.on_decode_cq(
            call,
            Some(grid.into()),
            None,
            format!("CQ {call} {grid}"),
            -10,
            0.1,
            1200.0,
            "20M",
            "FT8",
            true,
            now,
        );
    }

    #[test]
    fn calling_order_follows_the_displayed_sort_top_down() {
        let mut q = CallQueue::new(3, 90, 600, true, true);
        q.my_grid = "FN42".into();
        q.add("FAR1", "", QueueKey::new("20m", "ft8"));
        q.add("NEAR1", "", QueueKey::any());
        q.add("MID1", "", QueueKey::any());
        let now = Instant::now();
        heard_cq(&mut q, "FAR1", "PM95", now); // Japan
        heard_cq(&mut q, "NEAR1", "FN43", now);
        heard_cq(&mut q, "MID1", "EM73", now); // Georgia

        let pick = |q: &mut CallQueue| {
            q.clear_active();
            match q.try_pick_next("20M", "FT8", false, Instant::now()).unwrap() {
                QueueAction::ReplyToCq { cq, .. } => cq.call,
                _ => panic!("expected ReplyToCq"),
            }
        };
        // Whatever the pane shows first is what gets called first.
        for sort in [QueueSort::Near, QueueSort::Far, QueueSort::Manual, QueueSort::CalledLow] {
            q.sort = sort;
            let top = q.priority_order("20M", "FT8")[0].0.clone();
            let shown = q.flat_entries()[0].1.call.clone();
            assert_eq!(top, shown, "{sort:?}: priority order is the displayed order");
            assert_eq!(pick(&mut q), shown, "{sort:?}: top entry is called first");
        }
        q.sort = QueueSort::Near;
        assert_eq!(pick(&mut q), "NEAR1");
        q.sort = QueueSort::Far;
        assert_eq!(pick(&mut q), "FAR1");
    }

    #[test]
    fn levers_are_just_another_sort_key() {
        let mut q = CallQueue::new(3, 90, 600, true, true);
        q.add("K1ABC", "", QueueKey::any());
        q.add("W1AW", "", QueueKey::any());
        q.set_lever("DX", 50);
        let now = Instant::now();
        q.on_decode_cq("K1ABC", Some("FN42".into()), None, "CQ K1ABC FN42".into(), -8, 0.1, 1200.0, "20M", "FT8", true, now);
        q.on_decode_cq("W1AW", Some("FN31".into()), Some("DX".into()), "CQ DX W1AW FN31".into(), -9, 0.1, 1300.0, "20M", "FT8", true, now);
        // A non-queued CQ that also matches the lever.
        q.on_decode_cq("JA1XYZ", Some("PM95".into()), Some("DX".into()), "CQ DX JA1XYZ PM95".into(), -12, 0.2, 1500.0, "20M", "FT8", true, now);

        let pick = |q: &mut CallQueue| {
            q.clear_active();
            match q.try_pick_next("20M", "FT8", false, Instant::now()).unwrap() {
                QueueAction::ReplyToCq { cq, .. } => cq.call,
                _ => panic!("expected ReplyToCq"),
            }
        };
        // Manual sort: levers do not reorder anything, and the unqueued DX is not called.
        q.sort = QueueSort::Manual;
        assert_eq!(pick(&mut q), "K1ABC");
        assert!(!q.priority_order("20M", "FT8").is_empty());
        // Lever sort: the lever-weighted queued station goes to the top of the pane and is called.
        q.sort = QueueSort::Lever;
        assert_eq!(q.flat_entries()[0].1.call, "W1AW", "pane shows the lever order");
        assert_eq!(pick(&mut q), "W1AW");
        // Unqueued lever matches are called only when switched on.
        q.lever_unqueued = true;
        q.remove("K1ABC", None);
        q.remove("W1AW", None);
        let p = pick(&mut q);
        assert!(p == "JA1XYZ" || p == "W1AW", "a DX lever match, not the plain CQ: {p}");
    }

    #[test]
    fn queue_priority_levers_and_persistence() {
        let mut q = CallQueue::new(3, 90, 600, false, true);
        q.add("K1ABC", "rare", QueueKey::new("20m", "ft8"));
        q.add("W1AW", "", QueueKey::any());
        q.set_lever("DX", 50);
        q.lever_unqueued = true;

        let now = Instant::now();
        q.on_decode_cq(
            "K1ABC",
            Some("FN42".into()),
            None,
            "CQ K1ABC FN42".into(),
            -8,
            0.1,
            1200.0,
            "20M",
            "FT8",
            true,
            now,
        );
        q.on_decode_cq(
            "JA1XYZ",
            Some("PM95".into()),
            Some("DX".into()),
            "CQ DX JA1XYZ PM95".into(),
            -12,
            0.2,
            1500.0,
            "20M",
            "FT8",
            true,
            now,
        );

        // In the Lever sort, DX=50 outranks K1ABC in the queue (and non-queued DX CQs are eligible).
        q.sort = QueueSort::Lever;
        let act = q.try_pick_next("20M", "FT8", false, now).unwrap();
        match act {
            QueueAction::ReplyToCq { cq, .. } => assert_eq!(cq.call, "JA1XYZ"),
            _ => panic!("expected ReplyToCq"),
        }

        // Skip JA1XYZ -> next pick should be K1ABC
        q.skip_active();
        let act2 = q.try_pick_next("20M", "FT8", false, now).unwrap();
        match act2 {
            QueueAction::ReplyToCq { cq, .. } => assert_eq!(cq.call, "K1ABC"),
            _ => panic!("expected ReplyToCq"),
        }

        // Persist & restore
        let dir = tempdir().unwrap();
        let path = dir.path().join("state.json");
        q.save_state(&path).unwrap();
        let mut q2 = CallQueue::new(3, 90, 600, false, false);
        let n = q2.load_state(&path).unwrap();
        assert_eq!(n, 2);
        assert_eq!(q2.levers.get("DX"), Some(&50));
    }

    #[test]
    fn tx_turn_and_silence_watchdogs() {
        let mut q = CallQueue::new(2, 60, 600, false, true);
        q.add("K1ABC", "", QueueKey::any());
        let now = Instant::now();
        q.on_decode_cq(
            "K1ABC",
            None,
            None,
            "CQ K1ABC".into(),
            -5,
            0.0,
            1000.0,
            "20M",
            "FT8",
            true,
            now,
        );
        let _ = q.try_pick_next("20M", "FT8", false, now).unwrap();
        q.on_tx_turn_completed();
        assert!(q.check_turn_limit().is_none());
        // 2nd turn hits limit, applied once the reply slot has passed.
        q.on_tx_turn_completed();
        assert!(q.turns_exhausted());
        assert!(matches!(q.check_turn_limit(), Some(QueueAction::HaltAndRotate { .. })));
    }

    #[test]
    fn last_heard_sorts_newest_and_oldest_first() {
        let mut q = CallQueue::new(3, 90, 600, false, false);
        for c in ["K1AAA", "K2BBB", "K3CCC"] {
            q.add(c, "", QueueKey::new("20M", "FT8"));
        }
        for list in q.queues.values_mut() {
            for e in list.iter_mut() {
                e.last_heard_unix = match e.call.as_str() {
                    "K1AAA" => Some(100),
                    "K2BBB" => Some(300),
                    _ => None,
                };
            }
        }
        let calls = |q: &CallQueue| -> Vec<String> {
            q.flat_entries().into_iter().map(|(_, e)| e.call).collect()
        };
        q.sort = QueueSort::HeardNewest;
        assert_eq!(calls(&q), ["K2BBB", "K1AAA", "K3CCC"]);
        q.sort = QueueSort::HeardOldest;
        assert_eq!(calls(&q), ["K1AAA", "K2BBB", "K3CCC"]);
    }

    #[test]
    fn final_sort_puts_finishing_qsos_first_and_random_reshuffles() {
        let mut q = CallQueue::new(3, 90, 600, false, false);
        let calls_in = ["K1AAA", "K2BBB", "K3CCC", "K4DDD", "K5EEE", "K6FFF"];
        for c in calls_in {
            q.add(c, "", QueueKey::new("20M", "FT8"));
        }
        let calls = |q: &CallQueue| -> Vec<String> {
            q.flat_entries().into_iter().map(|(_, e)| e.call).collect()
        };
        let now = Instant::now();
        q.sort = QueueSort::Finishing;
        q.note_stage("K3CCC", 2, now);
        q.note_stage("K5EEE", 4, now);
        assert_eq!(calls(&q)[..2], ["K5EEE", "K3CCC"]);
        q.note_stage("K5EEE", 0, now); // e.g. now calling CQ
        assert_eq!(calls(&q)[0], "K3CCC");

        q.sort = QueueSort::Random;
        let mut seen = HashSet::new();
        for _ in 0..20 {
            q.reshuffle();
            let order = calls(&q);
            assert_eq!(order, calls(&q), "stable between reshuffles");
            seen.insert(order);
        }
        assert!(seen.len() > 1);
    }

    #[test]
    fn a_second_sort_orders_only_the_ties() {
        let mut q = CallQueue::new(3, 90, 600, false, true);
        q.my_grid = "EM28".into();
        let k = QueueKey::new("20m", "ft8");
        for (call, grid) in [("K1AAA", "EM29"), ("W1BBB", "FN31"), ("K2CCC", "PM95"), ("W2DDD", "JN58")] {
            q.add(call, "", k.clone());
            q.observe(call, -10, Some(grid));
        }
        for e in q.queues.get_mut(&k).unwrap() {
            e.attempts = u32::from(e.call == "K2CCC" || e.call == "W1BBB");
        }
        let calls = |q: &CallQueue| q.flat_entries().into_iter().map(|(_, e)| e.call).collect::<Vec<_>>();
        q.set_sort(QueueSort::CalledLow, Some(QueueSort::Far));
        assert_eq!(calls(&q), ["W2DDD", "K1AAA", "K2CCC", "W1BBB"]);
        assert_eq!(q.sort_name(), "called-low+far");
        assert_eq!(QueueSort::parse_order(&q.sort_name()), Some((QueueSort::CalledLow, Some(QueueSort::Far))));

        q.set_sort(QueueSort::Manual, Some(QueueSort::Far));
        assert_eq!(q.then, None, "Manual takes no second sort");
        q.set_sort(QueueSort::Far, Some(QueueSort::Far));
        assert_eq!(q.then, None);
        assert_eq!(QueueSort::parse_order("final bogus"), None);
        assert_eq!(QueueSort::parse_order("final far loud"), None);
    }

    #[test]
    fn a_stepped_unheard_timeout_waits_before_removing() {
        let mut q = CallQueue::new(3, 90, 600, false, true);
        let k = QueueKey::new("20m", "ft8");
        q.add("K1AAA", "", k.clone());
        let now = unix_now_s();
        q.queues.get_mut(&k).unwrap()[0].last_heard_unix = Some(now - 3_600);
        assert!(q.cycle_expire() > 0);
        assert!(q.prune_entries(now).is_empty(), "held while still choosing");
        q.expire_changed = Some(Instant::now() - RULE_HOLD);
        assert_eq!(q.prune_entries(now).len(), 1);
    }

    #[test]
    fn a_stepped_call_limit_waits_before_removing() {
        let mut q = CallQueue::new(3, 90, 600, false, true);
        let k = QueueKey::new("20m", "ft8");
        q.add("K1AAA", "", k.clone());
        q.queues.get_mut(&k).unwrap()[0].attempts = 2;
        assert_eq!(q.cycle_max_calls(), 1);
        assert!(q.prune_entries(unix_now_s()).is_empty(), "held while still choosing");
        q.max_calls_changed = Some(Instant::now() - RULE_HOLD);
        assert_eq!(q.prune_entries(unix_now_s()).len(), 1);
    }

    #[test]
    fn every_sort_name_reads_back() {
        for s in QueueSort::ALL {
            assert_eq!(QueueSort::from_name(s.name()), Some(s));
        }
    }
}
