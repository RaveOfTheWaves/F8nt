//! Sending under a compound ("stroke") callsign such as `W1AW/0KS`.
//!
//! FT8 carries such a call in full only in a type 4 message, which the upstream
//! packer receives but cannot send. The CQ and the closing messages go out that
//! way, so the full call is on the air; reports carry it as a hash, which the
//! other station resolves from our CQ.

use ft8core::{
    append_crc14, codeword_to_data_symbols, codeword_to_ft4_data_symbols, hash_call,
    insert_costas_sync, insert_ft4_sync, ldpc_encode, scramble_ft4,
};

use crate::Mode;

const BASE38: &[u8] = b" 0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ/";

/// A call with a `/` other than the `/P` and `/R` that standard messages carry.
pub fn is_compound(call: &str) -> bool {
    let call = call.trim().to_ascii_uppercase();
    call.contains('/')
        && !call.ends_with("/P")
        && !call.ends_with("/R")
        && call.len() <= 11
        && call.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'/')
}

/// How to send `message`, when its sender is a compound call.
pub(crate) enum Stroke {
    /// A type 4 message, packed here.
    Bits([u8; 77]),
    /// A standard message with our call hashed.
    Text(String),
}

pub(crate) fn rewrite(message: &str) -> Option<Stroke> {
    let upper = message.to_ascii_uppercase();
    let tokens: Vec<&str> = upper.split_whitespace().collect();
    if tokens.first() == Some(&"CQ") {
        // Type 4 has no room for a directive or a grid.
        let call = tokens.iter().find(|t| is_compound(t))?;
        return Some(Stroke::Bits(type4(0, call, 0, true)));
    }
    let (to, from) = (tokens.first()?, tokens.get(1)?);
    if !is_compound(from) {
        return None;
    }
    let to = to.trim_start_matches('<').trim_end_matches('>');
    let closing = match tokens.get(2) {
        Some(&"RRR") => Some(1),
        Some(&"RR73") => Some(2),
        Some(&"73") => Some(3),
        _ => None,
    };
    Some(match closing {
        Some(n) if tokens.len() == 3 => Stroke::Bits(type4(hash_call(to, 12), from, n, false)),
        _ => {
            let mut hashed = vec![tokens[0].to_string(), format!("<{from}>")];
            hashed.extend(tokens[2..].iter().map(|t| t.to_string()));
            Stroke::Text(hashed.join(" "))
        }
    })
}

/// `<hashed other call> call [RRR|RR73|73]`, or `CQ call`.
fn type4(other_hash: u32, call: &str, closing: u8, cq: bool) -> [u8; 77] {
    let n58 = format!("{call:>11}").bytes().fold(0u64, |n, c| {
        n * 38 + BASE38.iter().position(|b| *b == c).unwrap_or(0) as u64
    });
    let mut bits = [0u8; 77];
    let mut put = |at: usize, width: usize, value: u64| {
        for i in 0..width {
            bits[at + i] = ((value >> (width - 1 - i)) & 1) as u8;
        }
    };
    put(0, 12, u64::from(other_hash));
    put(12, 58, n58);
    put(71, 2, u64::from(closing));
    put(73, 1, u64::from(cq));
    put(74, 3, 4);
    bits
}

/// Audio for a packed message, as the upstream encoder builds it.
pub(crate) fn audio(mut bits: [u8; 77], mode: Mode, freq_hz: f32, sample_rate: u32) -> Vec<f32> {
    let wave = match mode {
        Mode::Ft4 => {
            scramble_ft4(&mut bits);
            let word = ldpc_encode(&append_crc14(&bits));
            jt9r::gen_ft4wave(&insert_ft4_sync(&codeword_to_ft4_data_symbols(&word)), freq_hz)
        }
        _ => {
            let word = ldpc_encode(&append_crc14(&bits));
            jt9r::gen_ft8wave(&insert_costas_sync(&codeword_to_data_symbols(&word)), freq_hz)
        }
    };
    jt9r::resample(&wave, 12_000, sample_rate)
}
