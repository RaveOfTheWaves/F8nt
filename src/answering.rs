//! Answering machine: a priority queue of stations that called *us* while we were busy.
//!
//! Stations that direct a call (grid / report / R-report) at our callsign while the
//! sequencer is occupied are parked here instead of being dropped. When we are free they are
//! answered *before* anything from the regular call queue.

use std::time::{Duration, Instant};

use crate::qso::DirectedPayload;

/// How long an unanswered caller stays on the machine.
pub const AM_TTL: Duration = Duration::from_secs(300);
/// Most callers kept at once (the stalest is dropped first).
pub const AM_MAX: usize = 12;
/// A caller heard this recently is taken to be still calling.
const STILL_CALLING: Duration = Duration::from_secs(35);
/// Calls after which a caller moves ahead of the rest.
const PERSISTENT: u32 = 3;

/// Which waiting caller is answered first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AmOrder {
    /// Heard most recently, then most calls.
    #[default]
    Recent,
    /// Waiting longest.
    First,
    Loud,
    Weak,
    /// Farthest from our grid.
    Far,
}

impl AmOrder {
    pub const ALL: [AmOrder; 5] = [Self::Recent, Self::First, Self::Loud, Self::Weak, Self::Far];

    pub fn name(self) -> &'static str {
        match self {
            Self::Recent => "recent",
            Self::First => "first",
            Self::Loud => "loud",
            Self::Weak => "weak",
            Self::Far => "far",
        }
    }

    pub fn describe(self) -> &'static str {
        match self {
            Self::Recent => "heard most recently",
            Self::First => "waiting longest",
            Self::Loud => "strongest signal",
            Self::Weak => "weakest signal",
            Self::Far => "farthest away",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|o| o.name().eq_ignore_ascii_case(s.trim()))
    }
}

#[derive(Debug, Clone)]
pub struct AmEntry {
    pub call: String,
    pub grid: Option<String>,
    /// Their most recent message to us (used to resume the QSO at the right step).
    pub payload: DirectedPayload,
    pub snr: i32,
    pub freq_hz: f32,
    pub is_even: bool,
    pub first_heard: Instant,
    pub last_heard: Instant,
    pub count: u32,
    /// Answered without success; waiting for them to call again.
    pub tried: bool,
    /// Already logged minutes ago and calling again: run the exchange, don't log it twice.
    pub repeat: bool,
}

impl AmEntry {
    /// Short label for the message type.
    pub fn kind(&self) -> &'static str {
        match self.payload {
            _ if self.repeat => "Again",
            DirectedPayload::Grid(_) => "Grid",
            DirectedPayload::Report(_) => "Rpt",
            DirectedPayload::RReport(_) => "R-Rpt",
            _ => "Call",
        }
    }
}

#[derive(Debug)]
pub struct AnsweringMachine {
    /// Kept in answering order by [`Self::sort`].
    pub entries: Vec<AmEntry>,
    pub disabled: bool,
    /// Most callers kept; 0 means no limit.
    pub max: usize,
    pub order: AmOrder,
    /// Our grid, for [`AmOrder::Far`].
    pub my_grid: String,
}

impl Default for AnsweringMachine {
    fn default() -> Self {
        Self { entries: Vec::new(), disabled: false, max: AM_MAX, order: AmOrder::Recent, my_grid: String::new() }
    }
}

impl AnsweringMachine {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// True for messages that mean "please work me" (not closing messages).
    pub fn is_call(payload: &DirectedPayload) -> bool {
        matches!(
            payload,
            DirectedPayload::Grid(_) | DirectedPayload::Report(_) | DirectedPayload::RReport(_)
        )
    }

    /// Record a call to us. Returns true if this is a new caller.
    pub fn observe(
        &mut self,
        call: &str,
        payload: &DirectedPayload,
        snr: i32,
        freq_hz: f32,
        is_even: bool,
        now: Instant,
    ) -> bool {
        if self.disabled || !Self::is_call(payload) {
            return false;
        }
        let call = call.to_ascii_uppercase();
        let grid = match payload {
            DirectedPayload::Grid(g) => Some(g.clone()),
            _ => None,
        };
        if let Some(e) = self.entries.iter_mut().find(|e| e.call == call) {
            e.last_heard = now;
            e.count += 1;
            e.tried = false;
            e.payload = payload.clone();
            e.snr = snr;
            e.freq_hz = freq_hz;
            e.is_even = is_even;
            if grid.is_some() {
                e.grid = grid;
            }
            return false;
        }
        if self.max > 0 {
            self.trim(self.max - 1);
        }
        self.entries.push(AmEntry {
            call,
            grid,
            payload: payload.clone(),
            snr,
            freq_hz,
            is_even,
            first_heard: now,
            last_heard: now,
            count: 1,
            tried: false,
            repeat: false,
        });
        true
    }

    /// Drop callers not heard for [`AM_TTL`]. Returns their callsigns.
    pub fn prune(&mut self, now: Instant) -> Vec<String> {
        let mut gone = Vec::new();
        self.entries.retain(|e| {
            let keep = now.saturating_duration_since(e.last_heard) < AM_TTL;
            if !keep {
                gone.push(e.call.clone());
            }
            keep
        });
        gone
    }

    /// Drop the callers heard longest ago until at most `keep` are left.
    fn trim(&mut self, keep: usize) {
        while self.entries.len() > keep {
            let Some(i) = (0..self.entries.len()).min_by_key(|i| self.entries[*i].last_heard) else {
                return;
            };
            self.entries.remove(i);
        }
    }

    /// Change the size limit (0 = none), dropping the stalest callers over it.
    pub fn set_max(&mut self, max: usize) {
        self.max = max;
        if max > 0 {
            self.trim(max);
        }
    }

    /// Put the callers in answering order; those already tried go last.
    pub fn sort(&mut self, now: Instant) {
        let (order, mine) = (self.order, self.my_grid.clone());
        self.entries.sort_by_cached_key(|e| {
            // Other orders favour whoever is still calling, then the persistent.
            let still = now.saturating_duration_since(e.last_heard) < STILL_CALLING;
            let tier = match order {
                AmOrder::Recent => (false, false),
                _ => (!still, e.count < PERSISTENT),
            };
            let metric: i64 = match order {
                AmOrder::Recent => 0,
                AmOrder::First => -(now.saturating_duration_since(e.first_heard).as_millis() as i64),
                AmOrder::Loud => -i64::from(e.snr),
                AmOrder::Weak => i64::from(e.snr),
                AmOrder::Far => -e
                    .grid
                    .as_deref()
                    .and_then(|g| crate::queue::grid_distance_km(&mine, g))
                    .map_or(-1, |km| km as i64),
            };
            (e.tried, tier, metric, std::cmp::Reverse((e.last_heard, e.count)))
        });
    }

    /// Remove and return the caller to answer next.
    pub fn take_best(&mut self) -> Option<AmEntry> {
        self.sort(Instant::now());
        let i = self.entries.iter().position(|e| !e.tried)?;
        Some(self.entries.remove(i))
    }

    pub fn mark_repeat(&mut self, call: &str) {
        if let Some(e) = self.entries.iter_mut().find(|e| e.call.eq_ignore_ascii_case(call)) {
            e.repeat = true;
        }
    }

    /// Put back a caller we answered but did not complete. They stay listed (until
    /// [`AM_TTL`] after they were last heard) and are retried once they call again.
    pub fn give_back(&mut self, mut entry: AmEntry) {
        let full = self.max > 0 && self.entries.len() >= self.max;
        if full || self.entries.iter().any(|e| e.call == entry.call) {
            return;
        }
        entry.tried = true;
        self.entries.push(entry);
    }

    pub fn take(&mut self, call: &str) -> Option<AmEntry> {
        let i = self.entries.iter().position(|e| e.call.eq_ignore_ascii_case(call))?;
        Some(self.entries.remove(i))
    }

    pub fn remove(&mut self, call: &str) -> bool {
        self.take(call).is_some()
    }

    pub fn clear(&mut self) -> usize {
        let n = self.entries.len();
        self.entries.clear();
        n
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn observe_dedupes_ignores_finals_and_expires() {
        let mut am = AnsweringMachine::new();
        let t0 = Instant::now();
        assert!(am.observe("k1abc", &DirectedPayload::Grid("FN42".into()), -10, 1200.0, true, t0));
        // Repeat from the same station: not new, count goes up, newest payload kept.
        assert!(!am.observe("K1ABC", &DirectedPayload::Report(-5), -8, 1210.0, true, t0));
        assert_eq!(am.len(), 1);
        assert_eq!(am.entries[0].count, 2);
        assert_eq!(am.entries[0].grid.as_deref(), Some("FN42"));
        // Closing messages never queue.
        assert!(!am.observe("W2XYZ", &DirectedPayload::Rr73, -5, 900.0, false, t0));
        assert!(!am.observe("W2XYZ", &DirectedPayload::SeventyThree, -5, 900.0, false, t0));
        assert_eq!(am.len(), 1);
        assert!(am.prune(t0 + Duration::from_secs(60)).is_empty());
        assert_eq!(am.prune(t0 + AM_TTL + Duration::from_secs(1)), vec!["K1ABC"]);
        assert!(am.is_empty());
    }

    #[test]
    fn best_is_most_recent_then_most_persistent_and_disable_works() {
        let mut am = AnsweringMachine::new();
        let t0 = Instant::now();
        am.observe("OLD", &DirectedPayload::Grid("AA00".into()), -5, 1000.0, true, t0);
        am.observe("NEW", &DirectedPayload::Grid("BB11".into()), -5, 1100.0, true, t0 + Duration::from_secs(30));
        assert_eq!(am.take_best().unwrap().call, "NEW");
        assert_eq!(am.take_best().unwrap().call, "OLD");
        assert!(am.take_best().is_none());
        am.disabled = true;
        assert!(!am.observe("X", &DirectedPayload::Grid("CC22".into()), -5, 1000.0, true, t0));
        assert!(am.is_empty());
    }

    #[test]
    fn capped_and_stalest_dropped() {
        let mut am = AnsweringMachine::new();
        let t0 = Instant::now();
        for i in 0..(AM_MAX + 3) {
            am.observe(&format!("K{i}AAA"), &DirectedPayload::Grid("AA00".into()), -5, 1000.0, true, t0 + Duration::from_secs(i as u64));
        }
        assert_eq!(am.len(), AM_MAX);
        assert!(!am.entries.iter().any(|e| e.call == "K0AAA"));
    }

    #[test]
    fn orders_and_size_limit() {
        let mut am = AnsweringMachine::new();
        am.my_grid = "EM28".into();
        am.max = 0;
        let t0 = Instant::now();
        let at = |s| t0 + Duration::from_secs(s);
        for i in 0..30 {
            am.observe(&format!("K{i}AAA"), &DirectedPayload::Grid("EM29".into()), -10, 1000.0, true, at(0));
        }
        assert_eq!(am.len(), 30);
        am.set_max(2);
        assert_eq!(am.len(), 2);
        am.clear();
        am.set_max(0);
        am.observe("NEAR", &DirectedPayload::Grid("EM29".into()), 5, 1000.0, true, at(1));
        am.observe("DX", &DirectedPayload::Grid("PM95".into()), -20, 1000.0, true, at(2));
        for (order, best) in [(AmOrder::First, "NEAR"), (AmOrder::Loud, "NEAR"), (AmOrder::Weak, "DX"), (AmOrder::Far, "DX"), (AmOrder::Recent, "DX")] {
            am.order = order;
            am.sort(at(3));
            assert_eq!(am.entries[0].call, best, "{}", order.name());
        }
        // Someone who keeps calling moves up, whatever the order.
        am.order = AmOrder::Far;
        am.observe("NEAR", &DirectedPayload::Grid("EM29".into()), 5, 1000.0, true, at(4));
        am.observe("NEAR", &DirectedPayload::Grid("EM29".into()), 5, 1000.0, true, at(5));
        am.sort(at(6));
        assert_eq!(am.entries[0].call, "NEAR");
    }
}
