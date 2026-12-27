//! Which stations would add something towards an award on a band, judged from the logs.
//!
//! "Worked", not "confirmed": the log does not record confirmations. States and countries
//! come from the grid square, so they are estimates near a border.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use crate::band::canon_band;

const US_STATES: &str = "AL AK AZ AR CA CO CT DE FL GA HI ID IL IN IA KS KY LA ME MD MA MI MN MS MO \
MT NE NV NH NJ NM NY NC ND OH OK OR PA RI SC SD TN TX UT VT VA WA WV WI WY";

/// ARRL America250 ran for calendar year 2026.
const A250_YEAR: &str = "2026";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Award {
    /// America250: the `W1AW/` portable station of each state.
    A250,
    /// Worked All States.
    Was,
    /// DXCC countries.
    Dxcc,
    /// Grid squares (VUCC on 6 m and up).
    Grid,
    /// CQ WPX prefixes.
    Wpx,
}

/// Priority order used unless changed with `--awards` / `:awards`.
pub const DEFAULT_AWARDS: &str = "a250,was,dxcc,grid";

impl Award {
    pub const ALL: [Award; 5] = [Award::A250, Award::Was, Award::Dxcc, Award::Grid, Award::Wpx];

    pub fn name(self) -> &'static str {
        match self {
            Award::A250 => "a250",
            Award::Was => "was",
            Award::Dxcc => "dxcc",
            Award::Grid => "grid",
            Award::Wpx => "wpx",
        }
    }

    /// Short mark shown beside a wanted station in the queue.
    pub fn tag(self) -> &'static str {
        match self {
            Award::A250 => "250",
            Award::Was => "ST",
            Award::Dxcc => "DX",
            Award::Grid => "GR",
            Award::Wpx => "PX",
        }
    }

    /// Read a priority list such as "was,dxcc" or "was dxcc". Repeats are dropped.
    pub fn parse_list(text: &str) -> Option<Vec<Award>> {
        let mut out = Vec::new();
        for part in text.split(|c: char| c == ',' || c.is_whitespace()).filter(|p| !p.is_empty()) {
            let award = Self::ALL.into_iter().find(|a| a.name().eq_ignore_ascii_case(part))?;
            if !out.contains(&award) {
                out.push(award);
            }
        }
        (!out.is_empty()).then_some(out)
    }

    pub fn list_name(list: &[Award]) -> String {
        list.iter().map(|a| a.name()).collect::<Vec<_>>().join(",")
    }
}

fn is_state(s: &str) -> bool {
    s.len() == 2 && US_STATES.split_whitespace().any(|x| x == s)
}

/// The state a `W1AW/` portable names in its suffix (`W1AW/4KY`, `W1AW/KH6`).
fn w1aw_suffix_state(call: &str) -> Option<String> {
    let suffix = call.strip_prefix("W1AW/")?;
    match suffix {
        "KH6" => Some("HI".into()),
        "KL7" => Some("AK".into()),
        _ => {
            let state = suffix.trim_start_matches(|c: char| c.is_ascii_digit());
            is_state(state).then(|| state.to_string())
        }
    }
}

/// State or three-letter country for a station.
fn region(call: &str, grid: Option<&str>) -> Option<String> {
    w1aw_suffix_state(call).or_else(|| {
        grid.and_then(crate::region::region_for_grid).map(str::to_string)
    })
}

/// WPX prefix: everything up to the last digit, with a portable call area taking over.
fn prefix(call: &str) -> Option<String> {
    let mut parts = call.split('/');
    let base = parts.next()?;
    let cut = base.rfind(|c: char| c.is_ascii_digit())?;
    let area = parts.next().and_then(|p| p.chars().next()).filter(char::is_ascii_digit);
    Some(match area {
        Some(d) => format!("{}{d}", &base[..cut]),
        None => base[..=cut].to_string(),
    })
}

/// What working `call` would count as for `award`, if we can tell.
fn key(award: Award, call: &str, grid: Option<&str>, band: &str, date: &str) -> Option<String> {
    match award {
        Award::A250 => {
            // 60 m did not count.
            (call.starts_with("W1AW/") && date.starts_with(A250_YEAR) && band != "60M")
                .then(|| region(call, grid))
                .flatten()
                .filter(|r| is_state(r))
        }
        Award::Was => region(call, grid).filter(|r| is_state(r)),
        Award::Dxcc => region(call, grid).map(|r| match r.as_str() {
            // Alaska and Hawaii are entities of their own.
            "AK" | "HI" => r,
            s if is_state(s) || s == "DC" => "USA".into(),
            _ => r,
        }),
        Award::Grid => grid.and_then(|g| g.get(..4)).map(str::to_ascii_uppercase),
        Award::Wpx => prefix(call),
    }
}

/// Everything already worked, per award and band.
#[derive(Debug, Clone, Default)]
pub struct Worked {
    set: HashSet<(Award, String, String)>,
}

impl Worked {
    /// `date` is the QSO's `YYYYMMDD`.
    pub fn add(&mut self, call: &str, grid: Option<&str>, band: &str, date: &str) {
        let (call, band) = (call.to_ascii_uppercase(), canon_band(band));
        for award in Award::ALL {
            if let Some(k) = key(award, &call, grid, &band, date) {
                self.set.insert((award, band.clone(), k));
            }
        }
    }

    /// The active log and every previous one the logbook knows about.
    pub fn load(active: &Path) -> Self {
        let (logs, _) = crate::logbook::list(active);
        let qsos: Vec<_> = logs
            .iter()
            .filter_map(|l| crate::logbook::read_qsos(&l.path).ok())
            .flatten()
            .collect();
        // A contact logged without a grid still counts if another one of theirs has it.
        let grids: HashMap<&str, &str> = qsos
            .iter()
            .filter(|q| !q.grid.is_empty())
            .map(|q| (q.call.as_str(), q.grid.as_str()))
            .collect();
        let mut worked = Self::default();
        for q in qsos.iter().filter(|q| !q.other_call) {
            let grid = Some(q.grid.as_str()).filter(|g| !g.is_empty()).or_else(|| grids.get(q.call.as_str()).copied());
            worked.add(&q.call, grid, &q.band, &q.date);
        }
        worked
    }

    /// The awards in `order` that working this station today on `band` would advance.
    pub fn wanted(&self, order: &[Award], call: &str, grid: Option<&str>, band: &str, date: &str) -> Vec<Award> {
        let (call, band) = (call.to_ascii_uppercase(), canon_band(band));
        order
            .iter()
            .copied()
            .filter(|&a| {
                key(a, &call, grid, &band, date).is_some_and(|k| !self.set.contains(&(a, band.clone(), k)))
            })
            .collect()
    }

    /// Higher is more wanted: an earlier award outweighs all the later ones together.
    pub fn score(&self, order: &[Award], call: &str, grid: Option<&str>, band: &str, date: &str) -> u32 {
        self.wanted(order, call, grid, band, date)
            .iter()
            .filter_map(|a| order.iter().position(|x| x == a))
            .map(|i| 1 << (order.len() - 1 - i))
            .sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wanted_is_per_band_and_follows_the_priority() {
        let order = Award::parse_list(DEFAULT_AWARDS).unwrap();
        let mut w = Worked::default();
        w.add("K5ABC", Some("EM12"), "20m", "20261225");
        let wanted = |w: &Worked, call: &str, grid, band| w.wanted(&order, call, grid, band, "20261226");

        // Same state, country and grid: nothing new on 20 m, everything on 40 m.
        assert!(wanted(&w, "K5XYZ", Some("EM12"), "20M").is_empty());
        assert_eq!(wanted(&w, "K5XYZ", Some("EM12"), "40M"), [Award::Was, Award::Dxcc, Award::Grid]);
        // W1AW/5TX counts for America250 even though Texas itself is worked.
        assert_eq!(wanted(&w, "W1AW/5TX", Some("EM12"), "20M"), [Award::A250]);
        assert!(wanted(&w, "W1AW/5TX", Some("EM12"), "60M").iter().all(|a| *a != Award::A250));
        assert!(w.wanted(&order, "W1AW/5TX", None, "20M", "20270101").is_empty(), "the event is over");

        let score = |call, grid| w.score(&order, call, grid, "20M", "20261226");
        let (a250, state, grid_only) = (score("W1AW/4KY", None), score("K4AA", Some("EM77")), score("K5DD", Some("EM13")));
        assert!(a250 > state && state > grid_only && grid_only > 0, "{a250} {state} {grid_only}");
    }

    #[test]
    fn keys_and_lists() {
        assert_eq!(w1aw_suffix_state("W1AW/7UT").as_deref(), Some("UT"));
        assert_eq!(w1aw_suffix_state("W1AW/KH6").as_deref(), Some("HI"));
        assert_eq!(w1aw_suffix_state("W1AW/4"), None);
        assert_eq!(prefix("N0TRG").as_deref(), Some("N0"));
        assert_eq!(prefix("W1AW/4KY").as_deref(), Some("W4"));
        assert_eq!(prefix("9A1AA/P").as_deref(), Some("9A1"));
        assert_eq!(Award::parse_list("was, dxcc was"), Some(vec![Award::Was, Award::Dxcc]));
        assert_eq!(Award::parse_list("was,nope"), None);
        assert_eq!(Award::parse_list(""), None);
    }
}
