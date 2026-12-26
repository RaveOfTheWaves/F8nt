use std::time::{Duration, Instant};

use clap::Parser;
use ft8_queue_engine::{Decode, Mode};
use f8nt::app::App;
use f8nt::config::Config;
use f8nt::dsp::DecodeBatch;
use f8nt::qso::QsoStage;
use f8nt::queue::QueueKey;
use f8nt::view::DecodeKind;
use tempfile::TempDir;

fn make_app(dir: &TempDir, extra: &[&str]) -> App {
    let state = dir.path().join("state.json");
    let adif = dir.path().join("log.adi");
    let mut args = vec![
        "f8nt",
        "--radio",
        "sim",
        "--call",
        "N0CALL",
        "--grid",
        "FN31",
        "--freq",
        "14074000",
        "--state-file",
        state.to_str().unwrap(),
        "--adif",
        adif.to_str().unwrap(),
    ];
    args.extend_from_slice(extra);
    App::new(Config::parse_from(args))
}

fn batch(msgs: &[(&str, i32, f32)], is_even: bool) -> DecodeBatch {
    DecodeBatch {
        utc_sec: 45,
        is_even,
        mode: Mode::Ft8,
        dial_freq_hz: 14_074_000,
        decodes: msgs
            .iter()
            .map(|(m, snr, f)| Decode {
                snr_db: *snr,
                dt_seconds: 0.1,
                freq_hz: *f,
                message: m.to_string(),
                ap_type: 0,
            })
            .collect(),
    }
}

#[test]
fn command_queue_add_del_up_down() {
    let dir = TempDir::new().unwrap();
    let mut app = make_app(&dir, &[]);
    assert!(app.apply_command("add K1ABC --band 20m --mode ft8 rare one").contains("K1ABC"));
    app.apply_command("add W1AW");
    app.apply_command("add JA1XYZ --band 20m --mode ft8");

    let key = QueueKey::new("20m", "ft8");
    let list = &app.queue.queues[&key];
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].call, "K1ABC");
    assert_eq!(list[0].note, "rare one");
    assert!(app.queue.queues.contains_key(&QueueKey::any()));

    app.apply_command("down K1ABC");
    assert_eq!(app.queue.queues[&key][1].call, "K1ABC");
    app.apply_command("up K1ABC");
    assert_eq!(app.queue.queues[&key][0].call, "K1ABC");

    assert!(app.apply_command("del K1ABC").contains("removed"));
    assert!(app.apply_command("rm NOBODY").contains("not found"));
    assert!(app.apply_command("clear 20m/ft8").contains("cleared"));
    assert!(!app.queue.queues.contains_key(&key));
    assert!(app.apply_command("clear").contains("cleared"));
    assert!(app.queue.queues.is_empty());
    app.shutdown();
}

#[test]
fn command_settings() {
    let dir = TempDir::new().unwrap();
    let mut app = make_app(&dir, &[]);

    app.apply_command("lever DX 75");
    assert_eq!(app.queue.levers.get("DX"), Some(&75));
    app.apply_command("unlever dx");
    assert!(app.queue.levers.is_empty());

    app.apply_command("arm");
    assert!(app.queue.armed);
    app.apply_command("disarm");
    assert!(!app.queue.armed);

    app.apply_command("band 40m");
    assert_eq!(app.radio_state.dial_freq_hz, 7_074_000);
    assert!(app.apply_command("band 99m").contains("unknown"));
    app.apply_command("freq 14.074");
    assert_eq!(app.radio_state.dial_freq_hz, 14_074_000);
    app.apply_command("freq 7074");
    assert_eq!(app.radio_state.dial_freq_hz, 7_074_000);
    app.apply_command("freq 10136000");
    assert_eq!(app.radio_state.dial_freq_hz, 10_136_000);

    app.apply_command("mode ft4");
    assert_eq!(app.mode, Mode::Ft4);
    app.apply_command("mode ft8");
    assert_eq!(app.mode, Mode::Ft8);

    app.apply_command("tx-turns 5");
    assert_eq!(app.queue.tx_turn_limit, 5);
    app.apply_command("silence-timeout 30");
    assert_eq!(app.queue.silence_timeout_s, 30);
    app.apply_command("cq-ttl 120");
    assert_eq!(app.queue.cq_ttl_s, 120);
    app.apply_command("tx-freq 1800");
    assert_eq!(app.qso.tx_freq_hz, 1800.0);
    assert!(app.apply_command("tx-freq 5000").contains("usage"));
    app.apply_command("tx-gain 0.3");
    assert_eq!(app.tx_gain, 0.3);

    assert_eq!(app.apply_command("power 45"), "radio power 45%");
    assert_eq!(app.radio_state.tx_drive_pct, Some(45));
    assert!(app.apply_command("power").contains("drive=45%"));
    assert!(app.apply_command("power 150").contains("usage"));

    app.apply_command("cq DX");
    assert!(app.qso.tx_enabled);
    assert_eq!(app.qso.stage, QsoStage::CallingCq);
    app.apply_command("halt");
    assert!(!app.qso.tx_enabled);

    assert!(app.apply_command("bogus").contains("unknown command"));
    app.apply_command("quit");
    assert!(app.should_quit);
    app.shutdown();
}

#[test]
fn sim_app_snapshot_and_clean_shutdown() {
    let dir = TempDir::new().unwrap();
    let mut app = make_app(&dir, &["--arm"]);
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline && !app.radio_state.connected {
        app.tick();
        std::thread::sleep(Duration::from_millis(20));
    }
    let snap = app.snapshot();
    assert_eq!(snap.my_call, "N0CALL");
    assert_eq!(snap.my_grid, "FN31");
    assert!(snap.radio.connected, "sim radio should report connected");
    assert!(snap.armed);
    assert_eq!(snap.digital_mode, Mode::Ft8);
    assert_eq!(snap.tx_messages[5], "CQ N0CALL FN31");
    assert!(!snap.event_log.is_empty());
    assert!(!snap.waterfall.is_empty());

    app.apply_command("add K1ABC");
    app.shutdown();
    let saved = std::fs::read_to_string(dir.path().join("state.json")).unwrap();
    assert!(saved.contains("K1ABC"));
}

#[test]
fn end_to_end_queue_to_qso_to_adif() {
    let dir = TempDir::new().unwrap();
    let mut app = make_app(&dir, &["--arm"]);
    app.apply_command("add K1ABC --band 20m --mode ft8");

    // Station heard calling CQ -> queue auto-replies.
    app.process_batch(batch(&[("CQ K1ABC FN42", -8, 1200.0)], true));
    assert_eq!(app.decodes.last().unwrap().kind, DecodeKind::QueuedMatch);
    assert_eq!(app.queue.active_call.as_deref(), Some("K1ABC"));
    assert_eq!(app.qso.dx_call, "K1ABC");
    assert_eq!(app.qso.stage, QsoStage::Calling);
    assert!(app.qso.tx_enabled);
    assert!(!app.qso.tx_even, "must answer on opposite parity");
    assert_eq!(app.qso.current_tx_message(), "K1ABC N0CALL FN31");

    // They answer with a report, then R-report: we owe RR73, but nothing is logged yet.
    app.process_batch(batch(&[("N0CALL K1ABC -12", -12, 1200.0)], true));
    assert_eq!(app.decodes.last().unwrap().kind, DecodeKind::DirectedToMe);
    assert_eq!(app.qso.stage, QsoStage::RReportSent);
    app.process_batch(batch(&[("N0CALL K1ABC R-10", -11, 1200.0)], true));
    assert_eq!(app.qso.stage, QsoStage::Rr73Sent);
    assert!(!dir.path().join("log.adi").exists(), "no log before their final");
    assert!(!app.queue.was_worked_today("K1ABC", "20M"));

    // Their closing 73 is the final: now it is logged.
    app.process_batch(batch(&[("N0CALL K1ABC 73", -11, 1200.0)], true));

    // Logged to ADIF, removed from queue, marked worked.
    let adif = std::fs::read_to_string(dir.path().join("log.adi")).unwrap();
    assert!(adif.contains("K1ABC"), "adif: {adif}");
    assert!(app.queue.queues.is_empty());
    assert!(app.queue.was_worked_today("K1ABC", "20M"));
    assert!(app.queue.active_call.is_none());
    assert!(app.event_log.iter().any(|l| l.contains("QSO!")));

    // A second CQ from the same station is flagged worked-before.
    app.process_batch(batch(&[("CQ K1ABC FN42", -8, 1200.0)], true));
    assert_eq!(app.decodes.last().unwrap().kind, DecodeKind::WorkedBefore);

    // State is persisted and ADIF reloaded as worked-before on restart.
    app.tick();
    app.shutdown();
    let app2 = make_app(&dir, &[]);
    assert!(app2.queue.was_worked_today("K1ABC", "20M"));
    app2.shutdown();
}

#[test]
fn decode_log_is_capped() {
    let dir = TempDir::new().unwrap();
    let mut app = make_app(&dir, &[]);
    for _ in 0..40 {
        let msgs: Vec<(&str, i32, f32)> = (0..10).map(|_| ("CQ DL2DEF JO31", -5, 900.0)).collect();
        app.process_batch(batch(&msgs, false));
    }
    assert_eq!(app.decodes.len(), 300);
    app.shutdown();
}

#[test]
fn config_file_save_and_auto_retain_across_restart() {
    use f8nt::settings::UserSettings;

    let dir = TempDir::new().unwrap();
    let cfg_path = dir.path().join("config.json");
    let cfg_str = cfg_path.to_string_lossy().to_string();

    let mut app = make_app(&dir, &["--config", &cfg_str]);
    assert!(app.apply_command("power 40").contains("40%"));
    assert!(app.apply_command("band 40m").contains("40M"));
    assert!(app.apply_command("tx-turns 5").contains("5"));
    assert!(app.apply_command("save").contains("saved settings"));
    assert!(cfg_path.exists());

    // Adjust power again before shutdown -> auto-retained on clean exit
    app.apply_command("power 55");
    app.shutdown();

    let loaded = UserSettings::load(&cfg_path).unwrap();
    assert_eq!(loaded.call, "N0CALL");
    assert_eq!(loaded.grid, "FN31");
    assert_eq!(loaded.power, Some(55));
    assert_eq!(loaded.band.as_deref(), Some("40M"));
    assert_eq!(loaded.tx_turns, 5);
}

#[test]
fn band_activity_newest_on_top_and_invert_option() {
    let dir = TempDir::new().unwrap();
    let mut app = make_app(&dir, &[]);
    app.process_batch(batch(&[("CQ K1OLD FN42", -10, 1000.0)], false));
    app.process_batch(batch(&[("CQ K2NEW EM10", -5, 1800.0)], true));

    // Default: newest decode on top (index 0)
    let snap = app.snapshot();
    assert_eq!(snap.decodes.len(), 2);
    assert_eq!(snap.decodes[0].message, "CQ K2NEW EM10");
    assert_eq!(snap.decodes[1].message, "CQ K1OLD FN42");
    assert_eq!(snap.decode_sel, 0);

    // Toggle invert via command -> oldest on top (index 0), newest at bottom (index 1)
    assert!(app.apply_command("invert-activity").contains("oldest on top"));
    let snap_inv = app.snapshot();
    assert_eq!(snap_inv.decodes[0].message, "CQ K1OLD FN42");
    assert_eq!(snap_inv.decodes[1].message, "CQ K2NEW EM10");
    assert_eq!(snap_inv.decode_sel, 1);
    app.shutdown();

    // CLI flag --invert-band-activity starts inverted
    let mut app2 = make_app(&dir, &["--invert-band-activity"]);
    app2.process_batch(batch(&[("CQ K1OLD FN42", -10, 1000.0)], false));
    app2.process_batch(batch(&[("CQ K2NEW EM10", -5, 1800.0)], true));
    let snap2 = app2.snapshot();
    assert_eq!(snap2.decodes[0].message, "CQ K1OLD FN42");
    assert_eq!(snap2.decodes[1].message, "CQ K2NEW EM10");
    assert_eq!(snap2.decode_sel, 1);
    app2.shutdown();
}

#[test]
fn selecting_directed_rrr_in_band_activity_sets_tx5() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use f8nt::qso::{QsoStage, TxSlot};

    let dir = TempDir::new().unwrap();
    let mut app = make_app(&dir, &[]);

    // User moved on to calling another station
    app.process_batch(batch(&[("CQ W1AW FN31", -5, 1500.0)], true));
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(app.qso.dx_call, "W1AW");
    assert_eq!(app.qso.active_tx, TxSlot::Tx1);

    // Meanwhile KD8OBA keeps calling "N0CALL KD8OBA RRR"
    app.process_batch(batch(&[("N0CALL KD8OBA RRR", -25, 200.0)], false));
    // Newest decode is at top (decode_sel == 0); pressing Enter selects it and sets Tx5 (73)
    app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(app.qso.dx_call, "KD8OBA");
    assert_eq!(app.qso.active_tx, TxSlot::Tx5);
    assert_eq!(app.qso.stage, QsoStage::Completed);
    assert!(app.qso.tx_enabled);
    assert!(app.qso.tx_even);
    assert_eq!(app.qso.current_tx_message(), "KD8OBA N0CALL 73");
    app.shutdown();
}

#[test]
fn drop_qso_returns_to_armed_or_cq() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use f8nt::qso::{QsoStage, TxSlot};

    // Case 1: Calling CQ -> station answers -> press 'd' -> drops QSO & returns to CQ
    let dir = TempDir::new().unwrap();
    let mut app = make_app(&dir, &[]);
    app.handle_key(KeyEvent::new(KeyCode::Char('C'), KeyModifiers::NONE));
    assert_eq!(app.qso.stage, QsoStage::CallingCq);
    assert!(app.return_to_cq);

    app.process_batch(batch(&[("N0CALL K1ABC FN42", -8, 1200.0)], true));
    assert_eq!(app.qso.dx_call, "K1ABC");
    assert_eq!(app.qso.stage, QsoStage::ReportSent);

    app.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE));
    assert!(app.qso.dx_call.is_empty());
    assert_eq!(app.qso.stage, QsoStage::CallingCq);
    assert_eq!(app.qso.active_tx, TxSlot::Tx6);
    assert!(app.qso.tx_enabled);
    app.shutdown();

    // Case 2: Armed queue -> active QSO -> press 'd' -> drops QSO, stays armed, picks next
    let dir2 = TempDir::new().unwrap();
    let mut app2 = make_app(&dir2, &["--arm"]);
    app2.apply_command("add K1ABC");
    app2.apply_command("add K2DEF");
    app2.process_batch(
        batch(
            &[("CQ K1ABC FN42", -5, 1100.0), ("CQ K2DEF EM10", -6, 1600.0)],
            false,
        ),
    );
    assert_eq!(app2.qso.dx_call, "K1ABC");

    app2.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE));
    assert!(app2.queue.armed);
    assert_eq!(app2.qso.dx_call, "K2DEF");
    app2.shutdown();
}

#[test]
fn a_on_recent_cq_unadds_and_x_removes_queue_entry() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use f8nt::view::{ModalState, Pane};

    let key = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
    let dir = TempDir::new().unwrap();
    let mut app = make_app(&dir, &[]);
    app.process_batch(batch(&[("CQ K1ABC FN42", -8, 1200.0)], true));
    app.focused = Pane::RecentCqs;

    let arrow = |c| KeyEvent::new(c, KeyModifiers::NONE);
    // 'a' is the global manual add: the modal opens blank in every pane.
    app.handle_key(key('a'));
    assert!(matches!(app.modal, ModalState::AddCall { ref call, .. } if call.is_empty()));
    app.modal = ModalState::None;

    // Right arrow adds the highlighted CQ straight to the queue; a second press is a no-op.
    app.handle_key(arrow(KeyCode::Right));
    app.handle_key(arrow(KeyCode::Right));
    assert_eq!(app.queue.flat_entries().len(), 1);
    // Left arrow removes it again.
    app.handle_key(arrow(KeyCode::Left));
    assert!(app.queue.flat_entries().is_empty());
    assert!(matches!(app.modal, ModalState::None));

    // 'x' in the Queue pane removes the highlighted line, even mid-QSO.
    app.apply_command("add K1ABC");
    app.apply_command("add W2XYZ");
    app.focused = Pane::Queue;
    app.queue_sel = 1;
    app.handle_key(key('x'));
    let left: Vec<String> = app.queue.flat_entries().into_iter().map(|(_, e)| e.call).collect();
    assert_eq!(left.len(), 1);
    assert_eq!(app.queue_sel, 0);
    app.shutdown();
}

#[test]
fn plus_in_recent_cqs_adds_all() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use f8nt::view::Pane;

    let dir = TempDir::new().unwrap();
    let mut app = make_app(&dir, &[]);
    app.process_batch(batch(
        &[("CQ K1ABC FN42", -8, 1200.0), ("CQ W2XYZ FN20", -12, 1500.0), ("CQ N3AAA FM19", -5, 900.0)],
        true,
    ));
    app.apply_command("add K1ABC");
    app.focused = Pane::RecentCqs;
    app.handle_key(KeyEvent::new(KeyCode::Char('+'), KeyModifiers::NONE));
    assert_eq!(app.queue.flat_entries().len(), 3);
    // Idempotent.
    assert!(app.apply_command("add-cqs").contains("queued 0"));
    assert_eq!(app.queue.flat_entries().len(), 3);
    app.shutdown();
}

#[test]
fn w_key_toggles_answering_machine() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let dir = TempDir::new().unwrap();
    let mut app = make_app(&dir, &[]);
    let w = KeyEvent::new(KeyCode::Char('W'), KeyModifiers::NONE);
    assert!(app.snapshot().am_enabled);
    app.handle_key(w);
    assert!(!app.snapshot().am_enabled);
    app.handle_key(w);
    assert!(app.snapshot().am_enabled);
    app.shutdown();
}

#[test]
fn hunt_mode_turns_recent_cqs_into_heard_and_clears_on_switch() {
    let dir = TempDir::new().unwrap();
    let mut app = make_app(&dir, &[]);
    app.process_batch(batch(&[("CQ K1ABC FN42", -8, 1200.0)], true));
    app.process_batch(batch(&[("N3AAA W2XYZ -10", -12, 1500.0)], false));
    // Pounce: only the CQ is listed.
    assert_eq!(app.snapshot().recent_cqs.len(), 1);

    // Switching mode clears the roster so it rebuilds fresh.
    app.apply_command("hunt");
    assert!(app.snapshot().hunt);
    assert!(app.snapshot().recent_cqs.is_empty());
    app.apply_command("hunt"); // already hunting: no second clear
    app.process_batch(batch(&[("CQ K1ABC FN42", -8, 1200.0)], true));
    app.process_batch(batch(&[("N3AAA W2XYZ -10", -12, 1500.0)], false));
    let calls: Vec<String> = app.snapshot().recent_cqs.into_iter().map(|c| c.call).collect();
    assert!(calls.contains(&"K1ABC".to_string()) && calls.contains(&"W2XYZ".to_string()));
    assert!(!calls.contains(&"N3AAA".to_string()), "addressee is not a transmitter we heard");
    app.apply_command("hunt");

    app.apply_command("pounce");
    assert!(app.snapshot().recent_cqs.is_empty());
    app.shutdown();
}

#[test]
fn heard_me_screen_opens_navigates_and_closes() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use f8nt::heardme::RawSpot;
    use f8nt::view::ModalState;

    let dir = TempDir::new().unwrap();
    let mut app = make_app(&dir, &[]);
    // Off by default: nothing connects, `:heard` just reports.
    assert!(app.apply_command("heard").contains("OFF"));
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    for (i, (call, grid)) in [("JA1XYZ", "PM95"), ("G4ABC", "IO91")].iter().enumerate() {
        app.heard.add(
            &RawSpot {
                seq: Some(i as u64),
                sender: "N0CALL".into(),
                receiver: (*call).into(),
                receiver_grid: (*grid).into(),
                snr_db: -9,
                band: "20M".into(),
                mode: "FT8".into(),
                freq_hz: 14_074_000,
                time_unix: now - i as i64,
            },
            "N0CALL",
            "FN31",
        );
    }
    let key = |c| KeyEvent::new(c, KeyModifiers::NONE);
    assert!(app.snapshot().heard.is_none(), "view data is only built while open");
    app.handle_key(key(KeyCode::Char('B')));
    assert!(matches!(app.modal, ModalState::HeardMe { sel: 0 }));
    let h = app.snapshot().heard.expect("heard view");
    assert!(!h.enabled);
    assert_eq!(h.spots.len(), 2);
    assert!(h.me.is_some());
    app.handle_key(key(KeyCode::Char('j')));
    assert!(matches!(app.modal, ModalState::HeardMe { sel: 1 }));
    app.handle_key(key(KeyCode::Char('j')));
    assert!(matches!(app.modal, ModalState::HeardMe { sel: 1 }), "clamped at the last row");
    app.handle_key(key(KeyCode::Char('c')));
    assert!(app.heard.is_empty());
    app.handle_key(key(KeyCode::Esc));
    assert!(matches!(app.modal, ModalState::None));
    app.shutdown();
}

#[test]
fn stray_finals_do_not_log() {
    let dir = TempDir::new().unwrap();
    let mut app = make_app(&dir, &[]);
    // Never worked these stations: lone 73 / RR73 / RRR must not create QSOs.
    app.process_batch(batch(&[("N0CALL K1ABC 73", -5, 1000.0)], true));
    app.process_batch(batch(&[("N0CALL W2XYZ RR73", -5, 1400.0)], true));
    app.process_batch(batch(&[("N0CALL N9OLD RRR", -5, 1800.0)], true));
    assert!(!dir.path().join("log.adi").exists());
    assert!(app.qso.dx_call.is_empty(), "stray finals must not hijack the sequencer");
    assert!(!app.qso.tx_enabled);
    app.shutdown();
}

#[test]
fn rr73_from_the_dx_logs_with_their_report() {
    let dir = TempDir::new().unwrap();
    let mut app = make_app(&dir, &[]);
    app.apply_command("cq");
    app.process_batch(batch(&[("N0CALL K1ABC FN42", -8, 1200.0)], true));
    app.process_batch(batch(&[("N0CALL K1ABC R-10", -8, 1200.0)], true));
    assert!(!dir.path().join("log.adi").exists());
    app.process_batch(batch(&[("N0CALL K1ABC RR73", -8, 1200.0)], true));
    let adif = std::fs::read_to_string(dir.path().join("log.adi")).unwrap();
    assert!(adif.contains("K1ABC") && adif.contains("Rcvd: -10"), "{adif}");
    app.shutdown();
}

#[test]
fn band_activity_arrows_add_caller_and_target() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use f8nt::view::Pane;

    let arrow = |c| KeyEvent::new(c, KeyModifiers::NONE);
    let dir = TempDir::new().unwrap();
    let mut app = make_app(&dir, &[]);
    app.focused = Pane::BandActivity;
    let calls = |app: &f8nt::app::App| -> Vec<String> {
        let mut v: Vec<String> = app.queue.flat_entries().into_iter().map(|(_, e)| e.call).collect();
        v.sort();
        v
    };

    // "W5ABC K1XYZ -10": K1XYZ is calling W5ABC. Right = caller, Left = target.
    app.process_batch(batch(&[("W5ABC K1XYZ -10", -10, 1200.0)], true));
    app.decode_sel = 0;
    app.handle_key(arrow(KeyCode::Right));
    assert_eq!(calls(&app), vec!["K1XYZ"]);
    app.handle_key(arrow(KeyCode::Left));
    assert_eq!(calls(&app), vec!["K1XYZ", "W5ABC"]);

    // A CQ has no target: Left adds nothing, Right adds the CQing station.
    app.process_batch(batch(&[("CQ N2CQ FN20", -8, 1500.0)], false));
    app.decode_sel = 0;
    app.handle_key(arrow(KeyCode::Left));
    assert_eq!(calls(&app).len(), 2);
    app.handle_key(arrow(KeyCode::Right));
    assert_eq!(calls(&app), vec!["K1XYZ", "N2CQ", "W5ABC"]);
    app.shutdown();
}

#[test]
fn answering_machine_parks_callers_and_beats_the_queue() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use f8nt::view::Pane;

    let dir = TempDir::new().unwrap();
    let mut app = make_app(&dir, &["--arm"]);
    // A queued station is waiting to be called.
    app.process_batch(batch(&[("CQ Q1QQQ FN10", -9, 900.0)], true));
    app.apply_command("add Q1QQQ");

    // We are mid-QSO with K1ABC when W2NEW calls us: W2NEW is parked, not dropped.
    app.process_batch(batch(&[("N0CALL K1ABC -05", -5, 1200.0)], true));
    assert_eq!(app.qso.dx_call, "K1ABC");
    app.process_batch(batch(&[("N0CALL W2NEW FN20", -12, 1500.0)], false));
    assert_eq!(app.qso.dx_call, "K1ABC", "current QSO must not be hijacked");
    assert_eq!(app.am.len(), 1);
    assert_eq!(app.snapshot().answering[0].call, "W2NEW");
    // Repeated calls just bump the count; a closing message never parks.
    app.process_batch(batch(&[("N0CALL W2NEW FN20", -12, 1500.0), ("N0CALL Z9ZZZ 73", -9, 800.0)], false));
    assert_eq!(app.am.len(), 1);
    assert_eq!(app.am.entries[0].count, 2);

    // K1ABC finishes: the answering machine is answered before the call queue.
    app.process_batch(batch(&[("N0CALL K1ABC 73", -5, 1200.0)], true));
    assert_eq!(app.qso.dx_call, "W2NEW");
    assert!(app.am.is_empty());
    assert_eq!(
        app.queue.active_call.as_deref(),
        Some("W2NEW"),
        "the caller, not the queued Q1QQQ, is the active target"
    );

    // Pane plumbing: Tab skips the hidden pane; commands work.
    app.apply_command("am off");
    app.process_batch(batch(&[("N0CALL W3LATE FN30", -9, 1300.0)], false));
    assert!(app.am.is_empty(), "disabled machine parks nobody");
    app.apply_command("am on");
    app.focused = Pane::Queue;
    app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
    assert_eq!(app.focused, Pane::RecentCqs);
    app.shutdown();
}

#[test]
fn s_opens_sort_window_and_picks_an_option() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use f8nt::queue::QueueSort;
    use f8nt::view::ModalState;
    let dir = tempfile::TempDir::new().unwrap();
    let mut app = make_app(&dir, &[]);
    let press = |app: &mut App, c: KeyCode| app.handle_key(KeyEvent::new(c, KeyModifiers::NONE));
    press(&mut app, KeyCode::Char('s'));
    assert!(matches!(app.snapshot().modal, ModalState::Sort { sel: 0, .. }));
    press(&mut app, KeyCode::Up); // wraps to the last entry
    press(&mut app, KeyCode::Enter);
    assert_eq!(app.snapshot().queue_sort, QueueSort::Random);
    assert!(matches!(app.snapshot().modal, ModalState::None));
    press(&mut app, KeyCode::Char('s'));
    press(&mut app, KeyCode::Char('8'));
    assert_eq!(app.snapshot().queue_sort, QueueSort::HeardNewest);
    press(&mut app, KeyCode::Char('s'));
    press(&mut app, KeyCode::Char('f'));
    assert_eq!(app.snapshot().queue_sort, QueueSort::Finishing);
    press(&mut app, KeyCode::Char('s'));
    press(&mut app, KeyCode::Char('8'));
    press(&mut app, KeyCode::Char('s'));
    press(&mut app, KeyCode::Esc);
    assert_eq!(app.snapshot().queue_sort, QueueSort::HeardNewest);
}

#[test]
fn b_toggles_single_band_view_and_clear_spares_hidden_entries() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use f8nt::view::Pane;
    let dir = tempfile::TempDir::new().unwrap();
    let mut app = make_app(&dir, &["--band", "20m"]);
    let press = |app: &mut App, c: char| app.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
    app.apply_command("add K1ABC");
    app.apply_command("add K2DEF --band 40m --mode ft8");
    assert_eq!(app.snapshot().queue_entries.len(), 2);
    while app.snapshot().focused != Pane::Queue {
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
    }
    press(&mut app, 'b');
    let snap = app.snapshot();
    assert!(snap.single_band);
    assert_eq!((snap.queue_entries.len(), snap.queue_hidden), (1, 1));
    press(&mut app, 'X');
    press(&mut app, 'X');
    press(&mut app, 'b');
    let snap = app.snapshot();
    assert_eq!(snap.queue_entries.len(), 1);
    assert_eq!(snap.queue_entries[0].1.call, "K2DEF");
}

#[test]
fn queue_sort_is_saved_in_the_config_and_restored() {
    use f8nt::queue::QueueSort;
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("config.json");
    let cfg_arg = path.to_str().unwrap();
    let mut app = make_app(&dir, &["--config", cfg_arg]);
    app.apply_command("sort recent");
    app.apply_command("save");
    assert!(std::fs::read_to_string(&path).unwrap().contains("\"queue_sort\": \"recent\""));
    let saved = f8nt::settings::UserSettings::load(&path).unwrap();
    assert_eq!(QueueSort::from_name(&saved.queue_sort), Some(QueueSort::HeardNewest));
}
