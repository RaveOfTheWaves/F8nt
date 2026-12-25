//! US state or country for a position, from embedded Natural Earth outlines
//! (public domain; regenerate with `scripts/gen_regions.py`).

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

const DATA: &str = include_str!("../data/regions.txt");

/// Positions this far (degrees) off every outline still get the nearest one: grid squares
/// are coarse, so coastal stations often land just offshore.
const NEAR_DEG: f32 = 1.5;

struct Ring {
    label: &'static str,
    pts: Vec<(f32, f32)>, // (lon, lat)
}

fn rings() -> &'static [Ring] {
    static RINGS: OnceLock<Vec<Ring>> = OnceLock::new();
    RINGS.get_or_init(|| {
        DATA.lines()
            .filter_map(|line| {
                let (label, coords) = line.split_once('|')?;
                let pts = coords
                    .split(' ')
                    .filter_map(|p| {
                        let (x, y) = p.split_once(',')?;
                        Some((x.parse::<f32>().ok()? / 100.0, y.parse::<f32>().ok()? / 100.0))
                    })
                    .collect();
                Some(Ring { label, pts })
            })
            .collect()
    })
}

fn edges(pts: &[(f32, f32)]) -> impl Iterator<Item = ((f32, f32), (f32, f32))> + '_ {
    pts.iter().copied().zip(pts.iter().copied().cycle().skip(1))
}

fn inside(pts: &[(f32, f32)], x: f32, y: f32) -> bool {
    edges(pts).fold(false, |odd, ((x1, y1), (x2, y2))| {
        let crosses = (y1 > y) != (y2 > y) && x < x1 + (y - y1) / (y2 - y1) * (x2 - x1);
        odd ^ crosses
    })
}

/// Distance from the point to segment `a`-`b`, with longitude scaled by `k` = cos(latitude).
fn segment_distance(a: (f32, f32), b: (f32, f32), x: f32, y: f32, k: f32) -> f32 {
    let (ax, ay, bx, by) = ((a.0 - x) * k, a.1 - y, (b.0 - x) * k, b.1 - y);
    let (dx, dy) = (bx - ax, by - ay);
    let len2 = dx * dx + dy * dy;
    let t = if len2 > 0.0 { (-(ax * dx + ay * dy) / len2).clamp(0.0, 1.0) } else { 0.0 };
    (ax + t * dx).hypot(ay + t * dy)
}

/// Two-letter state for US positions, otherwise the country name.
pub fn region_for(lat: f64, lon: f64) -> Option<&'static str> {
    let (x, y) = (lon as f32, lat as f32);
    // Even-odd across all of a region's rings, so holes (enclaves) are excluded.
    let mut hits: Vec<(&'static str, bool)> = Vec::new();
    for r in rings() {
        if inside(&r.pts, x, y) {
            match hits.iter_mut().find(|h| h.0 == r.label) {
                Some(h) => h.1 = !h.1,
                None => hits.push((r.label, true)),
            }
        }
    }
    if let Some((label, _)) = hits.into_iter().find(|h| h.1) {
        return Some(label);
    }
    let k = y.to_radians().cos();
    rings()
        .iter()
        .flat_map(|r| edges(&r.pts).map(move |(a, b)| (r.label, segment_distance(a, b, x, y, k))))
        .filter(|(_, d)| *d <= NEAR_DEG)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(label, _)| label)
}

/// [`region_for`] a Maidenhead grid, remembered: the panes ask on every redraw.
pub fn region_for_grid(grid: &str) -> Option<&'static str> {
    static CACHE: OnceLock<Mutex<HashMap<String, Option<&'static str>>>> = OnceLock::new();
    let mut cache = CACHE.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    if let Some(hit) = cache.get(grid) {
        return *hit;
    }
    let found = crate::queue::grid_to_latlon(grid).and_then(|(lat, lon)| region_for(lat, lon));
    cache.insert(grid.to_string(), found);
    found
}

#[cfg(test)]
mod tests {
    use super::region_for;
    use crate::queue::grid_to_latlon;

    #[test]
    fn grids_resolve_to_states_and_countries() {
        for (grid, want) in [
            ("EM28", "KS"), // square centre is just west of the state line
            ("EM38", "MO"),
            ("EM12KP", "TX"),
            ("FN31PR", "CT"),
            ("CM87", "CA"),
            ("BL11BH", "HI"),
            ("BP51", "AK"),
            ("PM95", "Japan"),
            ("JO62QM", "Germany"),
            ("GG66", "Brazil"),
            ("FN25DL", "Canada"),
            ("QF56", "Australia"),
        ] {
            let (lat, lon) = grid_to_latlon(grid).unwrap();
            assert_eq!(region_for(lat, lon), Some(want), "{grid}");
        }
        assert_eq!(region_for(-45.0, -130.0), None, "mid-Pacific");
    }
}
