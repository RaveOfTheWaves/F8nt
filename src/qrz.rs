//! Background QRZ.com Logbook API uploader (`https://logbook.qrz.com/api`).
//!
//! Runs on a dedicated worker thread so HTTPS uploads never stall the TUI or DSP loops.

use std::collections::HashMap;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crossbeam_channel::{bounded, Receiver, Sender};

use crate::adif::AdifRecord;

pub const DEFAULT_QRZ_API_URL: &str = "https://logbook.qrz.com/api";

/// Upload request sent to the background QRZ worker.
#[derive(Debug, Clone)]
pub struct QrzUploadJob {
    pub api_key: String,
    pub record: AdifRecord,
}

/// Outcome returned from the background QRZ worker.
#[derive(Debug, Clone)]
pub struct QrzUploadResult {
    pub call: String,
    pub ok: bool,
    pub detail: String,
}

/// Non-blocking QRZ Logbook upload worker.
pub struct QrzWorker {
    job_tx: Sender<QrzUploadJob>,
    pub result_rx: Receiver<QrzUploadResult>,
    _handle: JoinHandle<()>,
}

impl QrzWorker {
    pub fn spawn() -> Self {
        Self::spawn_with_url(DEFAULT_QRZ_API_URL.to_string())
    }

    pub fn spawn_with_url(endpoint: String) -> Self {
        let (job_tx, job_rx) = bounded::<QrzUploadJob>(32);
        let (res_tx, res_rx) = bounded::<QrzUploadResult>(32);

        let handle = thread::Builder::new()
            .name("qrz-uploader".to_string())
            .spawn(move || {
                let agent = ureq::AgentBuilder::new()
                    .timeout_connect(Duration::from_secs(10))
                    .timeout(Duration::from_secs(15))
                    .user_agent(&format!("F8nt/{}", env!("CARGO_PKG_VERSION")))
                    .build();

                while let Ok(job) = job_rx.recv() {
                    let res = upload_adif(&agent, &endpoint, &job.api_key, &job.record);
                    let _ = res_tx.send(res);
                }
            })
            .expect("spawn qrz-uploader thread");

        Self {
            job_tx,
            result_rx: res_rx,
            _handle: handle,
        }
    }

    pub fn submit(&self, api_key: String, record: AdifRecord) -> bool {
        self.job_tx.try_send(QrzUploadJob { api_key, record }).is_ok()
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
) -> QrzUploadResult {
    let adif = rec.format_line();
    let resp = agent
        .post(endpoint)
        .send_form(&[
            ("KEY", api_key.trim()),
            ("ACTION", "INSERT"),
            ("ADIF", adif.trim()),
        ]);

    match resp {
        Ok(r) => match r.into_string() {
            Ok(body) => parse_qrz_response(&rec.call, &body),
            Err(e) => QrzUploadResult {
                call: rec.call.clone(),
                ok: false,
                detail: format!("read response failed: {e}"),
            },
        },
        Err(ureq::Error::Status(code, r)) => {
            let body = r.into_string().unwrap_or_default();
            QrzUploadResult {
                call: rec.call.clone(),
                ok: false,
                detail: format!("HTTP {code}: {}", body.trim()),
            }
        }
        Err(ureq::Error::Transport(e)) => QrzUploadResult {
            call: rec.call.clone(),
            ok: false,
            detail: format!("network error: {e}"),
        },
    }
}

/// Parse QRZ Logbook `KEY=VALUE&...` response body.
pub fn parse_qrz_response(call: &str, body: &str) -> QrzUploadResult {
    let mut map: HashMap<String, String> = HashMap::new();
    for pair in body.trim().split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            map.insert(k.trim().to_ascii_uppercase(), url_decode(v.trim()));
        }
    }
    let result = map.get("RESULT").map(|s| s.as_str()).unwrap_or("");
    if result.eq_ignore_ascii_case("OK") || result.eq_ignore_ascii_case("REPLACE") {
        let logid = map.get("LOGID").map(|s| s.as_str()).unwrap_or("");
        let detail = if logid.is_empty() {
            result.to_string()
        } else {
            format!("LOGID={logid}")
        };
        QrzUploadResult {
            call: call.to_string(),
            ok: true,
            detail,
        }
    } else {
        let reason = map
            .get("REASON")
            .cloned()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| body.trim().to_string());
        QrzUploadResult {
            call: call.to_string(),
            ok: false,
            detail: reason,
        }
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
    use std::net::TcpListener;

    #[test]
    fn parse_qrz_ok_and_fail() {
        let ok = parse_qrz_response("K1ABC", "RESULT=OK&LOGID=1234567&COUNT=1");
        assert!(ok.ok);
        assert_eq!(ok.detail, "LOGID=1234567");

        let fail = parse_qrz_response("K1ABC", "RESULT=FAIL&REASON=invalid+api+key%21");
        assert!(!fail.ok);
        assert_eq!(fail.detail, "invalid api key!");
    }

    #[test]
    fn mask_key_hides_middle() {
        assert_eq!(mask_api_key("ABCD-1234-5678-WXYZ"), "ABCD****WXYZ");
        assert_eq!(mask_api_key("short"), "****");
    }

    #[test]
    fn worker_posts_adif_to_mock_qrz_server() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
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
            let req = String::from_utf8_lossy(&raw).to_string();
            assert!(req.contains("POST /api HTTP/1.1"), "req={req}");
            assert!(req.contains("KEY=TEST-KEY-1234"), "req={req}");
            assert!(req.contains("ACTION=INSERT"), "req={req}");
            assert!(req.contains("K1ABC"), "req={req}");

            let body = "RESULT=OK&LOGID=998877&COUNT=1";
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            stream.write_all(resp.as_bytes()).unwrap();
            stream.flush().unwrap();
        });

        let worker = QrzWorker::spawn_with_url(format!("http://127.0.0.1:{port}/api"));
        let rec = AdifRecord {
            call: "K1ABC".into(),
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
        };
        assert!(worker.submit("TEST-KEY-1234".into(), rec));
        let res = worker
            .result_rx
            .recv_timeout(Duration::from_secs(3))
            .unwrap();
        assert!(res.ok, "unexpected failure: {:?}", res);
        assert_eq!(res.call, "K1ABC");
        assert_eq!(res.detail, "LOGID=998877");
        server.join().unwrap();
    }
}
