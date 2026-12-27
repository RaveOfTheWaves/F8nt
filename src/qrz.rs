//! Background QRZ.com Logbook API uploader (`https://logbook.qrz.com/api`).
//!
//! Runs on a dedicated worker thread so HTTPS uploads never stall the TUI or DSP loops.
//! Uploads QRZ has not yet accepted are kept in a small file next to the ADIF log, so they
//! are resent after a restart. The API key is never written there: whatever key is
//! configured when an upload is sent is the one used.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use crossbeam_channel::{bounded, unbounded, Receiver, RecvTimeoutError, Sender, TryRecvError};
use serde::{Deserialize, Serialize};

use crate::adif::AdifRecord;

pub const DEFAULT_QRZ_API_URL: &str = "https://logbook.qrz.com/api";

/// Longest server text quoted in the log (error pages can be whole HTML documents).
const MAX_DETAIL_CHARS: usize = 200;

/// How long to wait on a request, and between tries.
#[derive(Debug, Clone, Copy)]
pub struct QrzTiming {
    pub timeout: Duration,
    /// Wait before the first retry; doubles each time after.
    pub first_retry: Duration,
    pub max_retry: Duration,
}

impl Default for QrzTiming {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(15),
            first_retry: Duration::from_secs(30),
            max_retry: Duration::from_secs(30 * 60),
        }
    }
}

impl QrzTiming {
    fn delay(&self, attempts: u32) -> Duration {
        let factor = 1u32 << attempts.saturating_sub(1).min(16);
        self.first_retry.saturating_mul(factor).min(self.max_retry)
    }
}

/// What happened to an upload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QrzOutcome {
    /// QRZ has the record.
    Uploaded,
    /// Transient failure; reported once, further tries are silent.
    Retrying,
    /// Refused for good; not tried again.
    Failed,
    /// The key was refused: everything is held until a different one is set.
    KeyRefused,
}

/// Outcome returned from the background QRZ worker.
#[derive(Debug, Clone)]
pub struct QrzUploadResult {
    pub call: String,
    pub band: String,
    pub mode: String,
    pub outcome: QrzOutcome,
    /// An earlier try for this record failed.
    pub retried: bool,
    pub detail: String,
}

/// QRZ's answer to one request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QrzReply {
    Accepted(String),
    Retry(String),
    /// The key, not the record, was refused.
    Auth(String),
    Rejected(String),
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "AdifRecord")]
struct AdifRecordDef {
    call: String,
    grid: String,
    mode: String,
    band: String,
    freq_mhz: String,
    rst_sent: String,
    rst_rcvd: String,
    qso_date: String,
    time_on: String,
    time_off: String,
    station_callsign: String,
    my_gridsquare: String,
    comment: String,
    #[serde(default)]
    my_sig: String,
    #[serde(default)]
    my_sig_info: String,
    #[serde(default)]
    operator: String,
    #[serde(default)]
    extra: Vec<(String, String)>,
}

#[derive(Serialize, Deserialize)]
struct Pending {
    #[serde(with = "AdifRecordDef")]
    record: AdifRecord,
    #[serde(skip)]
    id: u64,
    #[serde(skip)]
    attempts: u32,
    /// `None` = send as soon as possible.
    #[serde(skip)]
    not_before: Option<Instant>,
}

#[derive(Default)]
struct State {
    pending: Vec<Pending>,
    next_id: u64,
    key: Option<String>,
    /// QRZ refused `key`: send nothing until it changes.
    key_refused: bool,
    /// `None` if the existing file must not be overwritten.
    path: Option<PathBuf>,
    /// The owner is gone: send nothing more and leave the file alone.
    closed: bool,
}

impl State {
    fn save(&self) -> std::io::Result<()> {
        let Some(path) = self.path.as_deref() else {
            return Err(std::io::Error::other("the old file could not be read or copied aside"));
        };
        let data = serde_json::to_vec_pretty(&self.pending)?;
        crate::fsutil::write_atomic(path, &data, true)
    }
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(|e| e.into_inner())
}

/// Where the pending uploads for an ADIF log are kept.
pub fn pending_path(adif: &Path) -> PathBuf {
    let mut name = adif.as_os_str().to_owned();
    name.push(".qrz-pending.json");
    PathBuf::from(name)
}

/// Read the pending file, with messages for the log if anything was wrong with it.
fn load_pending(path: &Path, state: &mut State) -> Vec<String> {
    state.path = Some(path.to_path_buf());
    let err = match std::fs::read(path) {
        Ok(data) => match serde_json::from_slice::<Vec<Pending>>(&data) {
            Ok(list) => {
                for mut p in list {
                    p.id = state.next_id;
                    state.next_id += 1;
                    state.pending.push(p);
                }
                return Vec::new();
            }
            Err(e) => e.to_string(),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(e) => e.to_string(),
    };
    let mut notes = vec![format!("QRZ pending uploads unreadable ({}): {err}", path.display())];
    match crate::fsutil::keep_bad_copy(path) {
        Ok(bad) => notes.push(format!("kept a copy of the unreadable file at {}", bad.display())),
        Err(e) => {
            state.path = None;
            notes.push(format!("could not copy it aside: {e} — pending uploads will not be saved"));
        }
    }
    notes
}

/// Non-blocking QRZ Logbook upload worker.
pub struct QrzWorker {
    state: Arc<Mutex<State>>,
    wake_tx: Sender<()>,
    pub result_rx: Receiver<QrzUploadResult>,
    /// Problems found while loading the pending file.
    pub load_notes: Vec<String>,
}

impl QrzWorker {
    /// Nothing is sent until [`set_key`](Self::set_key) provides a key.
    pub fn spawn(endpoint: String, pending_file: PathBuf, timing: QrzTiming) -> Self {
        let mut initial = State::default();
        let load_notes = load_pending(&pending_file, &mut initial);
        let state = Arc::new(Mutex::new(initial));
        let (wake_tx, wake_rx) = bounded::<()>(1);
        let (res_tx, res_rx) = unbounded::<QrzUploadResult>();

        let shared = Arc::clone(&state);
        // Never joined: quitting must not wait on the network, and the file is already saved.
        thread::Builder::new()
            .name("qrz-uploader".to_string())
            .spawn(move || run(&shared, &endpoint, timing, &wake_rx, &res_tx))
            .expect("spawn qrz-uploader thread");

        Self {
            state,
            wake_tx,
            result_rx: res_rx,
            load_notes,
        }
    }

    /// Use this key from now on; `None` or blank holds all uploads.
    pub fn set_key(&self, key: Option<&str>) {
        let key = key.map(str::trim).filter(|k| !k.is_empty());
        let mut state = lock(&self.state);
        if state.key.as_deref() == key {
            return;
        }
        state.key = key.map(String::from);
        state.key_refused = false;
        for p in &mut state.pending {
            p.not_before = None;
        }
        drop(state);
        let _ = self.wake_tx.try_send(());
    }

    /// The log was renamed: keep the pending uploads beside it.
    pub fn set_pending_file(&self, path: PathBuf) -> std::io::Result<()> {
        let mut state = lock(&self.state);
        // `None` means the old file must not be touched; leave it where it is.
        let Some(old) = state.path.clone() else {
            return Ok(());
        };
        if old == path {
            return Ok(());
        }
        state.path = Some(path);
        if let Err(e) = state.save() {
            state.path = Some(old);
            return Err(e);
        }
        let _ = std::fs::remove_file(old);
        Ok(())
    }

    /// Queue a record. It is saved before this returns; an error means it is queued
    /// in memory only and would be lost on quit.
    pub fn submit(&self, record: AdifRecord) -> std::io::Result<()> {
        let saved = {
            let mut state = lock(&self.state);
            let id = state.next_id;
            state.next_id += 1;
            state.pending.push(Pending {
                record,
                id,
                attempts: 0,
                not_before: None,
            });
            state.save()
        };
        let _ = self.wake_tx.try_send(());
        saved
    }

    /// Uploads QRZ has not accepted yet.
    pub fn pending_count(&self) -> usize {
        lock(&self.state).pending.len()
    }
}

impl Drop for QrzWorker {
    fn drop(&mut self) {
        lock(&self.state).closed = true;
    }
}

fn run(
    state: &Mutex<State>,
    endpoint: &str,
    timing: QrzTiming,
    wake_rx: &Receiver<()>,
    res_tx: &Sender<QrzUploadResult>,
) {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(timing.timeout.min(Duration::from_secs(10)))
        .timeout(timing.timeout)
        .user_agent(&format!("F8nt/{}", env!("CARGO_PKG_VERSION")))
        .build();

    loop {
        if matches!(wake_rx.try_recv(), Err(TryRecvError::Disconnected)) {
            return;
        }
        // Fresh records go ahead of ones that have been failing.
        let now = Instant::now();
        let (job, next_due) = {
            let state = lock(state);
            match state.key.clone().filter(|_| !state.key_refused) {
                Some(key) => {
                    let job = state
                        .pending
                        .iter()
                        .filter(|p| p.not_before.is_none_or(|t| t <= now))
                        .min_by_key(|p| (p.attempts, p.id))
                        .map(|p| (p.id, p.record.clone(), key));
                    let next_due = state.pending.iter().filter_map(|p| p.not_before).min();
                    (job, next_due)
                }
                None => (None, None),
            }
        };

        let Some((id, record, key)) = job else {
            let woke = match next_due {
                Some(t) => wake_rx.recv_timeout(t.saturating_duration_since(now)),
                None => wake_rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            if woke == Err(RecvTimeoutError::Disconnected) {
                return;
            }
            continue;
        };

        let reply = upload_adif(&agent, endpoint, &key, &record);

        let mut state = lock(state);
        if state.closed {
            return;
        }
        let Some(i) = state.pending.iter().position(|p| p.id == id) else {
            continue;
        };
        let retried = state.pending[i].attempts > 0;
        let (outcome, detail) = match reply {
            QrzReply::Accepted(d) => (Some(QrzOutcome::Uploaded), d),
            // The key was changed while this was in flight: try the new one.
            QrzReply::Rejected(_) | QrzReply::Auth(_)
                if state.key.as_deref() != Some(key.as_str()) =>
            {
                continue
            }
            QrzReply::Auth(d) => {
                state.key_refused = true;
                (Some(QrzOutcome::KeyRefused), d)
            }
            QrzReply::Rejected(d) => (Some(QrzOutcome::Failed), d),
            QrzReply::Retry(d) => {
                let p = &mut state.pending[i];
                p.attempts = p.attempts.saturating_add(1);
                p.not_before = Some(Instant::now() + timing.delay(p.attempts));
                ((!retried).then_some(QrzOutcome::Retrying), d)
            }
        };
        if matches!(outcome, Some(QrzOutcome::Uploaded | QrzOutcome::Failed)) {
            state.pending.remove(i);
            // If this fails the record is resent next start, and QRZ calls it a duplicate.
            let _ = state.save();
        }
        drop(state);
        if let Some(outcome) = outcome {
            let _ = res_tx.send(QrzUploadResult {
                call: record.call,
                band: record.band,
                mode: record.mode,
                outcome,
                retried,
                detail,
            });
        }
    }
}

/// Mask an API key for display in logs/status (e.g. `ABCD-****-WXYZ`).
pub fn mask_api_key(key: &str) -> String {
    let k = key.trim();
    if k.len() <= 8 {
        return "****".to_string();
    }
    format!("{}****{}", &k[..4], &k[k.len() - 4..])
}

fn upload_adif(
    agent: &ureq::Agent,
    endpoint: &str,
    api_key: &str,
    rec: &AdifRecord,
) -> QrzReply {
    let adif = rec.format_line();
    let resp = agent
        .post(endpoint)
        .send_form(&[("KEY", api_key), ("ACTION", "INSERT"), ("ADIF", adif.trim())]);

    // Server text could echo the key back, so scrub it before it reaches the log.
    let clean = |text: String| {
        let text = text.replace(api_key, "****");
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        text.chars().take(MAX_DETAIL_CHARS).collect::<String>()
    };
    let reply = match resp {
        Ok(r) => match r.into_string() {
            Ok(body) => parse_qrz_response(&body),
            Err(e) => QrzReply::Retry(format!("read response failed: {e}")),
        },
        Err(ureq::Error::Status(code, r)) => {
            let body = r.into_string().unwrap_or_default();
            let detail = format!("HTTP {code}: {}", body.trim());
            if code == 401 || code == 403 {
                QrzReply::Auth(detail)
            } else if code >= 500 || code == 429 || code == 408 {
                QrzReply::Retry(detail)
            } else {
                QrzReply::Rejected(detail)
            }
        }
        Err(ureq::Error::Transport(e)) => QrzReply::Retry(format!("network error: {e}")),
    };
    match reply {
        QrzReply::Accepted(d) => QrzReply::Accepted(clean(d)),
        QrzReply::Retry(d) => QrzReply::Retry(clean(d)),
        QrzReply::Auth(d) => QrzReply::Auth(clean(d)),
        QrzReply::Rejected(d) => QrzReply::Rejected(clean(d)),
    }
}

/// Parse QRZ Logbook `KEY=VALUE&...` response body.
pub fn parse_qrz_response(body: &str) -> QrzReply {
    let mut map: HashMap<String, String> = HashMap::new();
    for pair in body.trim().split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            map.insert(k.trim().to_ascii_uppercase(), url_decode(v.trim()));
        }
    }
    let result = map.get("RESULT").map(|s| s.as_str()).unwrap_or("");
    if result.eq_ignore_ascii_case("OK") || result.eq_ignore_ascii_case("REPLACE") {
        let logid = map.get("LOGID").map(|s| s.as_str()).unwrap_or("");
        return QrzReply::Accepted(if logid.is_empty() {
            result.to_string()
        } else {
            format!("LOGID={logid}")
        });
    }
    let reason = map
        .get("REASON")
        .cloned()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| body.trim().to_string());
    if result.is_empty() {
        // Not a Logbook API answer at all (maintenance page, captive portal).
        QrzReply::Retry(format!("unexpected response: {reason}"))
    } else if reason.to_ascii_lowercase().contains("duplicate") {
        QrzReply::Accepted("already in the logbook".to_string())
    } else if result.eq_ignore_ascii_case("AUTH")
        || reason.to_ascii_lowercase().contains("api key")
    {
        QrzReply::Auth(reason)
    } else {
        QrzReply::Rejected(reason)
    }
}

fn url_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex, 16) {
                    out.push(val);
                    i += 3;
                    continue;
                }
            }
            out.push(bytes[i]);
            i += 1;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use tempfile::{tempdir, TempDir};

    const KEY: &str = "TEST-KEY-1234";
    const OK: (u16, &str) = (200, "RESULT=OK&LOGID=998877&COUNT=1");

    fn read_request(stream: &mut TcpStream) -> String {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
        let mut raw = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            let n = stream.read(&mut chunk).unwrap();
            if n == 0 {
                break;
            }
            raw.extend_from_slice(&chunk[..n]);
            if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                let hdr = String::from_utf8_lossy(&raw[..pos]);
                let cl = hdr
                    .lines()
                    .find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        k.eq_ignore_ascii_case("content-length")
                            .then(|| v.trim().parse::<usize>().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                if raw.len() >= pos + 4 + cl {
                    break;
                }
            }
        }
        String::from_utf8_lossy(&raw).to_string()
    }

    /// Mock QRZ: answers each request with whatever `reply` picks (`None` = never answer),
    /// and hands the requests back.
    fn mock(
        mut reply: impl FnMut(usize, &str) -> Option<(u16, &'static str)> + Send + 'static,
    ) -> (String, Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/api", listener.local_addr().unwrap());
        let (tx, rx) = unbounded();
        thread::spawn(move || {
            let mut silent = Vec::new();
            for (n, stream) in listener.incoming().enumerate() {
                let mut stream = stream.unwrap();
                let req = read_request(&mut stream);
                let answer = reply(n, &req);
                let _ = tx.send(req);
                let Some((code, body)) = answer else {
                    silent.push(stream);
                    continue;
                };
                let resp = format!(
                    "HTTP/1.1 {code} X\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });
        (url, rx)
    }

    /// A local port with nothing listening.
    fn dead_url() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        format!("http://{}/api", listener.local_addr().unwrap())
    }

    fn timing(first_ms: u64) -> QrzTiming {
        QrzTiming {
            timeout: Duration::from_millis(500),
            first_retry: Duration::from_millis(first_ms),
            max_retry: Duration::from_millis(first_ms * 4),
        }
    }

    fn worker(url: &str, dir: &TempDir, first_ms: u64) -> QrzWorker {
        QrzWorker::spawn(url.to_string(), dir.path().join("pending.json"), timing(first_ms))
    }

    fn rec(call: &str) -> AdifRecord {
        AdifRecord {
            my_sig: String::new(),
            my_sig_info: String::new(),
            operator: String::new(),
            extra: Vec::new(),
            call: call.into(),
            grid: "FN42".into(),
            mode: "FT8".into(),
            band: "20M".into(),
            freq_mhz: "14.075500".into(),
            rst_sent: "-08".into(),
            rst_rcvd: "-12".into(),
            qso_date: "20261223".into(),
            time_on: "180000".into(),
            time_off: "180100".into(),
            station_callsign: "N0TRG".into(),
            my_gridsquare: "EM28".into(),
            comment: "F8nt".into(),
        }
    }

    fn next(w: &QrzWorker) -> QrzUploadResult {
        w.result_rx.recv_timeout(Duration::from_secs(5)).unwrap()
    }

    fn saved(dir: &TempDir) -> String {
        std::fs::read_to_string(dir.path().join("pending.json")).unwrap()
    }

    #[test]
    fn parse_classifies_replies() {
        assert_eq!(
            parse_qrz_response("RESULT=OK&LOGID=1234567&COUNT=1"),
            QrzReply::Accepted("LOGID=1234567".into())
        );
        assert_eq!(
            parse_qrz_response("RESULT=AUTH&REASON=invalid+api+key%21"),
            QrzReply::Auth("invalid api key!".into())
        );
        assert_eq!(
            parse_qrz_response("RESULT=FAIL&REASON=wrong+station_callsign"),
            QrzReply::Rejected("wrong station_callsign".into())
        );
        assert!(matches!(
            parse_qrz_response("STATUS=FAIL&RESULT=FAIL&REASON=Unable+to+add+QSO+to+database%3A+duplicate"),
            QrzReply::Accepted(_)
        ));
        assert!(matches!(parse_qrz_response("<html>down</html>"), QrzReply::Retry(_)));
    }

    #[test]
    fn mask_key_hides_middle() {
        assert_eq!(mask_api_key("ABCD-1234-5678-WXYZ"), "ABCD****WXYZ");
        assert_eq!(mask_api_key("short"), "****");
    }

    #[test]
    fn backoff_doubles_up_to_the_cap() {
        let t = QrzTiming::default();
        assert_eq!(t.delay(1), Duration::from_secs(30));
        assert_eq!(t.delay(3), Duration::from_secs(120));
        assert_eq!(t.delay(u32::MAX), t.max_retry);
    }

    #[test]
    fn refused_key_holds_uploads_until_a_new_one_is_set() {
        let dir = tempdir().unwrap();
        let (url, requests) = mock(|_, req| {
            Some(if req.contains("KEY=GOOD-KEY") {
                OK
            } else {
                (200, "RESULT=AUTH&REASON=invalid+api+key")
            })
        });
        let w = worker(&url, &dir, 20);
        w.set_key(Some("BAD-KEY"));
        w.submit(rec("K1ABC")).unwrap();
        w.submit(rec("K2DEF")).unwrap();
        assert_eq!(next(&w).outcome, QrzOutcome::KeyRefused);
        requests.recv_timeout(Duration::from_secs(5)).unwrap();
        // Nothing more is sent, not even the other record or the same key again.
        w.set_key(Some("BAD-KEY"));
        assert!(requests.recv_timeout(Duration::from_millis(300)).is_err());
        assert_eq!(w.pending_count(), 2);
        assert!(saved(&dir).contains("K1ABC") && saved(&dir).contains("K2DEF"));

        w.set_key(Some("GOOD-KEY"));
        assert_eq!(next(&w).outcome, QrzOutcome::Uploaded);
        assert_eq!(next(&w).outcome, QrzOutcome::Uploaded);
        assert_eq!(w.pending_count(), 0);
    }

    #[test]
    fn auth_http_codes_hold_and_never_echo_the_key() {
        for answer in [(401, "no TEST-KEY-1234"), (403, "forbidden TEST-KEY-1234")] {
            let dir = tempdir().unwrap();
            let (url, _requests) = mock(move |_, _| Some(answer));
            let w = worker(&url, &dir, 10);
            w.set_key(Some(KEY));
            w.submit(rec("K1ABC")).unwrap();
            let res = next(&w);
            assert_eq!(res.outcome, QrzOutcome::KeyRefused, "{res:?}");
            assert!(!res.detail.contains(KEY), "{res:?}");
            assert_eq!(w.pending_count(), 1);
        }
    }

    #[test]
    fn worker_posts_adif_to_mock_qrz_server() {
        let dir = tempdir().unwrap();
        let (url, requests) = mock(|_, _| Some(OK));
        let w = worker(&url, &dir, 20);
        w.set_key(Some(KEY));
        w.submit(rec("K1ABC")).unwrap();
        let res = next(&w);
        assert_eq!((res.outcome, res.retried), (QrzOutcome::Uploaded, false));
        assert_eq!(res.call, "K1ABC");
        assert_eq!(res.detail, "LOGID=998877");
        let req = requests.recv().unwrap();
        for part in ["POST /api HTTP/1.1", "KEY=TEST-KEY-1234", "ACTION=INSERT", "K1ABC"] {
            assert!(req.contains(part), "req={req}");
        }
        assert_eq!(w.pending_count(), 0);
        assert_eq!(saved(&dir), "[]");
    }

    #[test]
    fn transient_errors_are_retried_and_reported_once() {
        let dir = tempdir().unwrap();
        let (url, requests) = mock(|n, _| match n {
            0 => Some((503, "busy")),
            1 => Some((429, "slow down")),
            2 => None, // times out
            _ => Some(OK),
        });
        let w = worker(&url, &dir, 20);
        w.set_key(Some(KEY));
        w.submit(rec("K1ABC")).unwrap();
        let first = next(&w);
        assert_eq!(first.outcome, QrzOutcome::Retrying);
        assert!(first.detail.contains("503"), "{first:?}");
        let last = next(&w);
        assert_eq!((last.outcome, last.retried), (QrzOutcome::Uploaded, true));
        assert_eq!(requests.try_iter().count(), 4);
        assert_eq!(w.pending_count(), 0);
    }

    #[test]
    fn permanent_failures_are_not_retried() {
        for answer in [
            (200, "RESULT=FAIL&REASON=missing+band+TEST-KEY-1234"),
            (400, "bad request"),
        ] {
            let dir = tempdir().unwrap();
            let (url, requests) = mock(move |_, _| Some(answer));
            let w = worker(&url, &dir, 10);
            w.set_key(Some(KEY));
            w.submit(rec("K1ABC")).unwrap();
            let res = next(&w);
            assert_eq!(res.outcome, QrzOutcome::Failed, "{res:?}");
            assert!(!res.detail.contains(KEY), "{res:?}");
            thread::sleep(Duration::from_millis(100));
            assert_eq!(requests.try_iter().count(), 1);
            assert_eq!(saved(&dir), "[]");
        }
    }

    #[test]
    fn a_waiting_retry_does_not_hold_up_other_uploads() {
        let dir = tempdir().unwrap();
        let (url, _requests) = mock(|_, req| {
            Some(if req.contains("K1ABC") { (500, "no") } else { OK })
        });
        let w = worker(&url, &dir, 60_000);
        w.set_key(Some(KEY));
        w.submit(rec("K1ABC")).unwrap();
        assert_eq!(next(&w).outcome, QrzOutcome::Retrying);
        w.submit(rec("K2DEF")).unwrap();
        let res = next(&w);
        assert_eq!((res.call.as_str(), res.outcome), ("K2DEF", QrzOutcome::Uploaded));
        assert_eq!(w.pending_count(), 1);
    }

    #[test]
    fn pending_uploads_survive_a_restart_and_use_the_current_key() {
        let dir = tempdir().unwrap();
        {
            let w = worker(&dead_url(), &dir, 60_000);
            w.set_key(Some("OLD-KEY-0000"));
            w.submit(rec("K1ABC")).unwrap();
            let res = next(&w);
            assert_eq!(res.outcome, QrzOutcome::Retrying);
            assert!(res.detail.starts_with("network error"), "{res:?}");
        }
        let file = saved(&dir);
        assert!(file.contains("K1ABC") && !file.contains("OLD-KEY"), "{file}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let meta = std::fs::metadata(dir.path().join("pending.json")).unwrap();
            assert_eq!(meta.permissions().mode() & 0o777, 0o600);
        }

        let (url, requests) = mock(|_, _| Some(OK));
        let w = worker(&url, &dir, 20);
        // No key: keep the entry and send nothing.
        w.set_key(Some("  "));
        thread::sleep(Duration::from_millis(100));
        assert!(requests.try_recv().is_err());
        assert_eq!(w.pending_count(), 1);
        w.set_key(Some(KEY));
        assert_eq!(next(&w).outcome, QrzOutcome::Uploaded);
        assert!(requests.recv().unwrap().contains("KEY=TEST-KEY-1234"));
        assert_eq!(saved(&dir), "[]");
    }

    #[test]
    fn unreadable_pending_file_is_copied_aside() {
        let dir = tempdir().unwrap();
        std::fs::write(dir.path().join("pending.json"), "not json").unwrap();
        let w = worker(&dead_url(), &dir, 60_000);
        assert_eq!(w.load_notes.len(), 2, "{:?}", w.load_notes);
        w.submit(rec("K1ABC")).unwrap();
        let bad = std::fs::read_to_string(dir.path().join("pending.json.bad")).unwrap();
        assert_eq!(bad, "not json");
        assert!(saved(&dir).contains("K1ABC"));
    }
}
