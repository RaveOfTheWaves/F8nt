//! Panics on background threads, held for the event log. Printing them would scramble
//! the screen, and the terminal must stay set up while the app is still running.

use std::sync::Mutex;

static PENDING: Mutex<Vec<String>> = Mutex::new(Vec::new());
const MAX_PENDING: usize = 16;

pub fn record(msg: String) {
    if let Ok(mut p) = PENDING.lock() {
        if p.len() < MAX_PENDING {
            p.push(msg);
        }
    }
}

pub fn take() -> Vec<String> {
    PENDING.lock().map(|mut p| std::mem::take(&mut *p)).unwrap_or_default()
}
