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

/// Three-letter code (ISO 3166 where one exists) for a country name in the data.
/// Two-letter US states pass through.
fn short_label(label: &'static str) -> &'static str {
    match label {
        "Afghanistan" => "AFG",
        "Åland" => "ALA",
        "Albania" => "ALB",
        "Algeria" => "DZA",
        "American Samoa" => "ASM",
        "Andorra" => "AND",
        "Angola" => "AGO",
        "Anguilla" => "AIA",
        "Antarctica" => "ATA",
        "Antigua and Barb." => "ATG",
        "Argentina" => "ARG",
        "Armenia" => "ARM",
        "Aruba" => "ABW",
        "Ashmore and Cartier Is." => "ACI",
        "Australia" => "AUS",
        "Austria" => "AUT",
        "Azerbaijan" => "AZE",
        "Bahamas" => "BHS",
        "Bahrain" => "BHR",
        "Bangladesh" => "BGD",
        "Barbados" => "BRB",
        "Belarus" => "BLR",
        "Belgium" => "BEL",
        "Belize" => "BLZ",
        "Benin" => "BEN",
        "Bermuda" => "BMU",
        "Bhutan" => "BTN",
        "Bolivia" => "BOL",
        "Bosnia and Herz." => "BIH",
        "Botswana" => "BWA",
        "Brazil" => "BRA",
        "Br. Indian Ocean Ter." => "IOT",
        "British Virgin Is." => "VGB",
        "Brunei" => "BRN",
        "Bulgaria" => "BGR",
        "Burkina Faso" => "BFA",
        "Burundi" => "BDI",
        "Cabo Verde" => "CPV",
        "Cambodia" => "KHM",
        "Cameroon" => "CMR",
        "Canada" => "CAN",
        "Cayman Is." => "CYM",
        "Central African Rep." => "CAF",
        "Chad" => "TCD",
        "Chile" => "CHL",
        "China" => "CHN",
        "Colombia" => "COL",
        "Comoros" => "COM",
        "Congo" => "COG",
        "Cook Is." => "COK",
        "Costa Rica" => "CRI",
        "Côte d'Ivoire" => "CIV",
        "Croatia" => "HRV",
        "Cuba" => "CUB",
        "Curaçao" => "CUW",
        "Cyprus" => "CYP",
        "Czechia" => "CZE",
        "Dem. Rep. Congo" => "COD",
        "Denmark" => "DNK",
        "Djibouti" => "DJI",
        "Dominica" => "DMA",
        "Dominican Rep." => "DOM",
        "Ecuador" => "ECU",
        "Egypt" => "EGY",
        "El Salvador" => "SLV",
        "Eq. Guinea" => "GNQ",
        "Eritrea" => "ERI",
        "Estonia" => "EST",
        "eSwatini" => "SWZ",
        "Ethiopia" => "ETH",
        "Faeroe Is." => "FRO",
        "Falkland Is." => "FLK",
        "Fiji" => "FJI",
        "Finland" => "FIN",
        "France" => "FRA",
        "Fr. Polynesia" => "PYF",
        "Fr. S. Antarctic Lands" => "ATF",
        "Gabon" => "GAB",
        "Gambia" => "GMB",
        "Georgia" => "GEO",
        "Germany" => "DEU",
        "Ghana" => "GHA",
        "Greece" => "GRC",
        "Greenland" => "GRL",
        "Grenada" => "GRD",
        "Guam" => "GUM",
        "Guatemala" => "GTM",
        "Guernsey" => "GGY",
        "Guinea" => "GIN",
        "Guinea-Bissau" => "GNB",
        "Guyana" => "GUY",
        "Haiti" => "HTI",
        "Heard I. and McDonald Is." => "HMD",
        "Honduras" => "HND",
        "Hong Kong" => "HKG",
        "Hungary" => "HUN",
        "Iceland" => "ISL",
        "India" => "IND",
        "Indian Ocean Ter." => "IOA",
        "Indonesia" => "IDN",
        "Iran" => "IRN",
        "Iraq" => "IRQ",
        "Ireland" => "IRL",
        "Isle of Man" => "IMN",
        "Israel" => "ISR",
        "Italy" => "ITA",
        "Jamaica" => "JAM",
        "Japan" => "JPN",
        "Jersey" => "JEY",
        "Jordan" => "JOR",
        "Kazakhstan" => "KAZ",
        "Kenya" => "KEN",
        "Kiribati" => "KIR",
        "Kosovo" => "XKX",
        "Kuwait" => "KWT",
        "Kyrgyzstan" => "KGZ",
        "Laos" => "LAO",
        "Latvia" => "LVA",
        "Lebanon" => "LBN",
        "Lesotho" => "LSO",
        "Liberia" => "LBR",
        "Libya" => "LBY",
        "Liechtenstein" => "LIE",
        "Lithuania" => "LTU",
        "Luxembourg" => "LUX",
        "Macao" => "MAC",
        "Madagascar" => "MDG",
        "Malawi" => "MWI",
        "Malaysia" => "MYS",
        "Maldives" => "MDV",
        "Mali" => "MLI",
        "Malta" => "MLT",
        "Marshall Is." => "MHL",
        "Mauritania" => "MRT",
        "Mauritius" => "MUS",
        "Mexico" => "MEX",
        "Micronesia" => "FSM",
        "Moldova" => "MDA",
        "Monaco" => "MCO",
        "Mongolia" => "MNG",
        "Montenegro" => "MNE",
        "Montserrat" => "MSR",
        "Morocco" => "MAR",
        "Mozambique" => "MOZ",
        "Myanmar" => "MMR",
        "Namibia" => "NAM",
        "Nauru" => "NRU",
        "N. Cyprus" => "NCY",
        "Nepal" => "NPL",
        "Netherlands" => "NLD",
        "New Caledonia" => "NCL",
        "New Zealand" => "NZL",
        "Nicaragua" => "NIC",
        "Niger" => "NER",
        "Nigeria" => "NGA",
        "Niue" => "NIU",
        "N. Mariana Is." => "MNP",
        "Norfolk Island" => "NFK",
        "North Korea" => "PRK",
        "North Macedonia" => "MKD",
        "Norway" => "NOR",
        "Oman" => "OMN",
        "Pakistan" => "PAK",
        "Palau" => "PLW",
        "Palestine" => "PSE",
        "Panama" => "PAN",
        "Papua New Guinea" => "PNG",
        "Paraguay" => "PRY",
        "Peru" => "PER",
        "Philippines" => "PHL",
        "Pitcairn Is." => "PCN",
        "Poland" => "POL",
        "Portugal" => "PRT",
        "Puerto Rico" => "PRI",
        "Qatar" => "QAT",
        "Romania" => "ROU",
        "Russia" => "RUS",
        "Rwanda" => "RWA",
        "Saint Helena" => "SHN",
        "Saint Lucia" => "LCA",
        "Samoa" => "WSM",
        "San Marino" => "SMR",
        "São Tomé and Principe" => "STP",
        "Saudi Arabia" => "SAU",
        "Senegal" => "SEN",
        "Serbia" => "SRB",
        "Seychelles" => "SYC",
        "S. Geo. and the Is." => "SGS",
        "Siachen Glacier" => "KAS",
        "Sierra Leone" => "SLE",
        "Singapore" => "SGP",
        "Sint Maarten" => "SXM",
        "Slovakia" => "SVK",
        "Slovenia" => "SVN",
        "Solomon Is." => "SLB",
        "Somalia" => "SOM",
        "Somaliland" => "SOL",
        "South Africa" => "ZAF",
        "South Korea" => "KOR",
        "Spain" => "ESP",
        "Sri Lanka" => "LKA",
        "S. Sudan" => "SSD",
        "St-Barthélemy" => "BLM",
        "St. Kitts and Nevis" => "KNA",
        "St-Martin" => "MAF",
        "St. Pierre and Miquelon" => "SPM",
        "St. Vin. and Gren." => "VCT",
        "Sudan" => "SDN",
        "Suriname" => "SUR",
        "Sweden" => "SWE",
        "Switzerland" => "CHE",
        "Syria" => "SYR",
        "Taiwan" => "TWN",
        "Tajikistan" => "TJK",
        "Tanzania" => "TZA",
        "Thailand" => "THA",
        "Timor-Leste" => "TLS",
        "Togo" => "TGO",
        "Tonga" => "TON",
        "Trinidad and Tobago" => "TTO",
        "Tunisia" => "TUN",
        "Turkey" => "TUR",
        "Turkmenistan" => "TKM",
        "Turks and Caicos Is." => "TCA",
        "Tuvalu" => "TUV",
        "Uganda" => "UGA",
        "Ukraine" => "UKR",
        "United Arab Emirates" => "ARE",
        "United Kingdom" => "GBR",
        "Uruguay" => "URY",
        "U.S. Virgin Is." => "VIR",
        "Uzbekistan" => "UZB",
        "Vanuatu" => "VUT",
        "Vatican" => "VAT",
        "Venezuela" => "VEN",
        "Vietnam" => "VNM",
        "Wallis and Futuna Is." => "WLF",
        "W. Sahara" => "ESH",
        "Yemen" => "YEM",
        "Zambia" => "ZMB",
        "Zimbabwe" => "ZWE",
        other => other,
    }
}

/// Two-letter state for US positions, otherwise a three-letter country code.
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
        return Some(short_label(label));
    }
    let k = y.to_radians().cos();
    rings()
        .iter()
        .flat_map(|r| edges(&r.pts).map(move |(a, b)| (r.label, segment_distance(a, b, x, y, k))))
        .filter(|(_, d)| *d <= NEAR_DEG)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(label, _)| short_label(label))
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
            ("PM95", "JPN"),
            ("JO62QM", "DEU"),
            ("GG66", "BRA"),
            ("FN25DL", "CAN"),
            ("QF56", "AUS"),
        ] {
            let (lat, lon) = grid_to_latlon(grid).unwrap();
            assert_eq!(region_for(lat, lon), Some(want), "{grid}");
        }
        assert_eq!(region_for(-45.0, -130.0), None, "mid-Pacific");
    }

    #[test]
    fn every_outline_has_a_short_label() {
        for r in super::rings() {
            let short = super::short_label(r.label);
            assert!(
                matches!(short.len(), 2 | 3) && short.bytes().all(|b| b.is_ascii_uppercase()),
                "{} has no code",
                r.label
            );
        }
    }
}
