//! SmartSDR TCP/IP text protocol parser and meter scaling helpers.

use std::collections::HashMap;

/// Parsed SmartSDR TCP line (`V`, `H`, `R`, `S`, `M`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SmartSdrLine {
    Version(String),
    Handle(u32),
    Response {
        seq: u32,
        err_code: u32,
        message: String,
    },
    Status {
        handle: u32,
        object: String,
        rest: String,
    },
    Message {
        num: u32,
        text: String,
    },
}

pub fn parse_line(raw: &str) -> Option<SmartSdrLine> {
    let line = raw.trim();
    if line.is_empty() {
        return None;
    }
    let first = line.as_bytes()[0];
    let body = &line[1..];
    match first {
        b'V' => Some(SmartSdrLine::Version(body.to_string())),
        b'H' => u32::from_str_radix(body.trim_start_matches("0x"), 16)
            .ok()
            .map(SmartSdrLine::Handle),
        b'R' => {
            let mut parts = body.splitn(3, '|');
            let seq = parts.next()?.parse::<u32>().ok()?;
            let err_str = parts.next()?;
            let err_code = u32::from_str_radix(err_str.trim_start_matches("0x"), 16)
                .unwrap_or(0xFFFF_FFFF);
            let message = parts.next().unwrap_or("").to_string();
            Some(SmartSdrLine::Response {
                seq,
                err_code,
                message,
            })
        }
        b'S' => {
            let (h_str, rest_all) = body.split_once('|')?;
            let handle = u32::from_str_radix(h_str.trim_start_matches("0x"), 16).unwrap_or(0);
            let mut parts = rest_all.splitn(2, ' ');
            let object = parts.next()?.to_string();
            let rest = parts.next().unwrap_or("").to_string();
            Some(SmartSdrLine::Status {
                handle,
                object,
                rest,
            })
        }
        b'M' => {
            let (n_str, text) = body.split_once('|')?;
            let num = u32::from_str_radix(n_str.trim_start_matches("0x"), 16).unwrap_or(0);
            Some(SmartSdrLine::Message {
                num,
                text: text.to_string(),
            })
        }
        _ => None,
    }
}

/// Split space-separated `key=value` tokens from a SmartSDR status body.
pub fn parse_kv_pairs(s: &str) -> Vec<(&str, &str)> {
    s.split_whitespace()
        .filter_map(|tok| tok.split_once('='))
        .collect()
}

/// Dynamic meter definition learned from `meter list` or `S0|meter ...`.
#[derive(Debug, Clone, Default)]
pub struct MeterDef {
    pub id: u16,
    pub src: String,
    pub num: u32,
    pub nam: String,
    pub unit: String,
}

/// Parse `#`-delimited `<id>.<attr>=<value>` meter definitions into `out`.
pub fn parse_meter_list(payload: &str, out: &mut HashMap<u16, MeterDef>) {
    for tok in payload.split('#') {
        let tok = tok.trim();
        if tok.is_empty() {
            continue;
        }
        let Some((id_str, rest)) = tok.split_once('.') else {
            continue;
        };
        let Ok(id) = id_str.parse::<u16>() else {
            continue;
        };
        let Some((key, val)) = rest.split_once('=') else {
            continue;
        };
        let entry = out.entry(id).or_insert_with(|| MeterDef {
            id,
            ..Default::default()
        });
        match key {
            "src" => entry.src = val.to_string(),
            "num" => entry.num = val.parse::<u32>().unwrap_or(0),
            "nam" => entry.nam = val.to_ascii_uppercase(),
            "unit" => entry.unit = val.to_string(),
            _ => {}
        }
    }
}

/// Convert raw signed 16-bit FlexRadio meter value to engineering units.
pub fn scale_meter_raw(raw: i16, unit: &str) -> f32 {
    match unit.to_ascii_lowercase().as_str() {
        "dbm" | "db" | "dbfs" | "swr" | "w" => (raw as f32) / 128.0,
        "volts" | "amps" => (raw as f32) / 256.0,
        "degc" | "degf" => (raw as f32) / 64.0,
        _ => raw as f32,
    }
}

/// Convert forward power in dBm to Watts (`10^((dBm - 30) / 10)`).
pub fn dbm_to_watts(dbm: f32) -> f32 {
    if dbm <= 0.0 {
        0.0
    } else {
        10.0_f32.powf((dbm - 30.0) / 10.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_smartsdr_lines() {
        assert_eq!(
            parse_line("V3.7.4.0"),
            Some(SmartSdrLine::Version("3.7.4.0".into()))
        );
        assert_eq!(parse_line("H1234ABCD"), Some(SmartSdrLine::Handle(0x1234ABCD)));
        assert_eq!(
            parse_line("R30|0|04000001"),
            Some(SmartSdrLine::Response {
                seq: 30,
                err_code: 0,
                message: "04000001".into(),
            })
        );
        assert_eq!(
            parse_line("S0|transmit rfpower=45 dax=1 mox=0"),
            Some(SmartSdrLine::Status {
                handle: 0,
                object: "transmit".into(),
                rest: "rfpower=45 dax=1 mox=0".into(),
            })
        );
    }

    #[test]
    fn meter_list_and_scaling() {
        let mut meters = HashMap::new();
        parse_meter_list(
            "16.src=TX-#16.num=1#16.nam=FWDPWR#16.unit=dBm#18.src=TX-#18.num=3#18.nam=SWR#18.unit=SWR#",
            &mut meters,
        );
        assert_eq!(meters[&16].nam, "FWDPWR");
        assert_eq!(meters[&18].nam, "SWR");

        let dbm = scale_meter_raw(6400, &meters[&16].unit);
        assert!((dbm - 50.0).abs() < 1e-4);
        assert!((dbm_to_watts(dbm) - 100.0).abs() < 0.01);

        let swr = scale_meter_raw(192, &meters[&18].unit);
        assert!((swr - 1.5).abs() < 1e-4);
    }
}
