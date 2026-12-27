//! Ratatui TUI renderer for `F8nt`.
//!
//! Consumes an immutable [`UiSnapshot`] and renders a high-contrast ham-radio
//! transceiver layout that adapts gracefully to terminal sizes >= 80x24.

use crate::answering::AmOrder;
use std::time::Instant;

use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, Borders, Cell, Clear, Gauge, List, ListItem, ListState, Paragraph, Row, Table,
    TableState, Wrap,
};
use ratatui::Frame;

use crate::band::{freq_to_band, mode_name};
use crate::dsp::{WATERFALL_MAX_HZ, WATERFALL_MIN_HZ};
use crate::qso::{format_snr, TxSlot};
use crate::queue::QueueSort;
use crate::view::{ActivateForm, DecodeKind, ModalState, Pane, QrzStatus, UiSnapshot, LOGGED_FLASH_MS};

/// Terminals narrower than this use the slim vertical layout.
pub const SLIM_WIDTH: u16 = 80;

/// Render the full FT8/FT4 transceiver TUI for the given [`UiSnapshot`].
pub fn render(frame: &mut Frame, snap: &UiSnapshot) {
    let area = frame.area();
    if area.width < 10 || area.height < 8 {
        let msg = Paragraph::new("Terminal too small (need >= 80x24)")
            .alignment(Alignment::Center)
            .style(Style::default().fg(Color::Yellow));
        frame.render_widget(msg, area);
        return;
    }

    // Narrow (portrait phone) terminals get a stacked, one-list-at-a-time layout.
    let slim = match snap.view_mode {
        crate::view::ViewMode::Slim => true,
        crate::view::ViewMode::Full => false,
        crate::view::ViewMode::Auto => area.width < SLIM_WIDTH,
    };
    if slim {
        render_slim(frame, area, snap);
    } else {
        // Adapt vertical proportions gracefully between compact (80x24) and tall terminals.
        let waterfall_h = if snap.collapsed.has("waterfall") {
            1
        } else if area.height >= 28 {
            6
        } else {
            5
        };
        let log_h = if snap.collapsed.has("log") {
            1
        } else if area.height >= 24 {
            7 // 5 event lines when there is room
        } else {
            3
        };

        let root = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(3),           // Top status bar + UTC slot gauge
                Constraint::Length(waterfall_h), // Waterfall / spectrum strip
                Constraint::Min(8),              // Main split: Band Activity | Right stack
                Constraint::Length(log_h),       // Rolling event log
                Constraint::Length(1),           // Footer / command line
            ])
            .split(area);

        render_top_bar(frame, root[0], snap, false);
        if snap.collapsed.has("waterfall") {
            render_waterfall_strip(frame, root[1], snap);
        } else {
            render_waterfall(frame, root[1], snap);
        }
        let main = run_status_row(frame, root[2], snap);
        render_main_area(frame, main, snap);
        if snap.collapsed.has("log") {
            render_bar(frame, root[3], snap, "log");
        } else {
            render_event_log(frame, root[3], snap);
        }
        render_footer(frame, root[4], snap, false);


    }

    match &snap.modal {
        ModalState::None | ModalState::Command { .. } => {}
        ModalState::AddCall {
            call,
            note,
            band,
            mode,
            field_idx,
        } => render_add_call_modal(frame, area, call, note, band, mode, *field_idx),
        ModalState::Activate(form) => render_activate_modal(frame, area, form),
        ModalState::Help => render_help_modal(frame, area),
        ModalState::Manual(view) => crate::manual::render(frame, area, view, snap.radio.ptt),
        ModalState::Sort { sel, then_col } => {
            render_sort_modal(frame, area, snap.queue_sort, snap.queue_sort_then, *sel, *then_col)
        }
        ModalState::AmOrder { sel } => render_am_order_modal(frame, area, snap.am_order, *sel),
        ModalState::HeardMe { sel } => crate::heard_ui::render_heard_screen(frame, area, snap, *sel),
        ModalState::Logbook { log_sel, qso_sel, on_logs, prompt } => {
            if let Some(view) = &snap.logbook {
                crate::logbook_ui::render(frame, area, view, *log_sel, *qso_sel, *on_logs, prompt.as_ref());
            }
        }
    }

    // Whole-screen green pulse (3 blinks) right after a QSO is logged.
    if let Some(b) = &snap.logged_banner {
        if b.age_ms < LOGGED_FLASH_MS && (b.age_ms / 200) % 2 == 0 {
            frame.buffer_mut().set_style(
                area,
                Style::default().bg(Color::Green).fg(Color::Black),
            );
        }
    }

    // Safety trip pop-up goes on top of everything else.
    if let Some(secs) = snap.idle_alert_s {
        render_idle_popup(frame, area, secs);
    }
    if let Some(a) = &snap.safety_alert {
        render_safety_popup(frame, area, a);
    }
}

/// Large, blinking-border pop-up shown when the power or SWR safety limit aborts TX.
fn render_safety_popup(frame: &mut Frame, area: Rect, alert: &crate::view::SafetyAlert) {
    let popup = centered_rect(54, 11, area);
    frame.render_widget(Clear, popup);
    let hot = (alert.age_ms / 400) % 2 == 0;
    let border = if hot { Color::Red } else { Color::LightRed };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(ratatui::widgets::BorderType::Thick)
        .border_style(Style::default().fg(border))
        .style(Style::default().bg(Color::Black))
        .title(Span::styled(
            " \u{26a0} TX SAFETY TRIP ",
            Style::default().fg(Color::White).bg(Color::Red).add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    let bold = |c: Color| Style::default().fg(c).add_modifier(Modifier::BOLD);
    let lines = vec![
        Line::from(Span::styled("TRANSMISSION STOPPED", bold(Color::Red))).alignment(Alignment::Center),
        Line::raw(""),
        Line::from(Span::styled(alert.reason.clone(), bold(Color::Yellow))).alignment(Alignment::Center),
        Line::raw(""),
        Line::from("TX disabled, call queue disarmed, QSO aborted.").alignment(Alignment::Center),
        Line::from(if alert.reason.starts_with("PA temperature") {
            "Let the radio cool; check its fan and airflow."
        } else {
            "Check antenna, tuner and drive level first."
        })
        .alignment(Alignment::Center),
        Line::raw(""),
        Line::from(vec![
            Span::styled("T", bold(Color::Green)),
            Span::raw(": clear lockout & re-enable TX   "),
            Span::styled("Enter/Esc", bold(Color::Cyan)),
            Span::raw(": dismiss"),
        ])
        .alignment(Alignment::Center),
    ];
    frame.render_widget(Paragraph::new(lines).wrap(ratatui::widgets::Wrap { trim: true }), inner);
}

fn render_idle_popup(frame: &mut Frame, area: Rect, secs: u64) {
    let popup = centered_rect(48, 12, area);
    frame.render_widget(Clear, popup);
    let bold = |c: Color| Style::default().fg(c).add_modifier(Modifier::BOLD);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(ratatui::widgets::BorderType::Thick)
        .border_style(Style::default().fg(Color::Red))
        .style(Style::default().bg(Color::Black))
        .title(Span::styled(" RUN TIMED OUT ", Style::default().fg(Color::White).bg(Color::Red).add_modifier(Modifier::BOLD)));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    let (h, m, s) = (secs / 3600, (secs / 60) % 60, secs % 60);
    let lines = vec![
        Line::from(Span::styled("TX DISABLED", bold(Color::Red))),
        Line::raw(""),
        Line::from("No key press for"),
        Line::from(Span::styled(format!("{h:02}:{m:02}:{s:02}"), bold(Color::Yellow))),
        Line::raw(""),
        Line::from(vec![Span::styled("T", bold(Color::Green)), Span::raw(": resume transmitting")]),
        Line::from(vec![Span::styled("Enter/Esc", bold(Color::Cyan)), Span::raw(": dismiss, stay off")]),
        Line::raw(""),
        Line::from(Span::styled("Tip: :run-timeout 20 sets minutes, 0 = off", Style::default().fg(Color::Gray))),
    ];
    frame.render_widget(Paragraph::new(lines).alignment(Alignment::Center), inner);
}

fn format_freq_mhz(hz: u64) -> String {
    let mhz = hz / 1_000_000;
    let khz = (hz % 1_000_000) / 1_000;
    let rem = hz % 1_000;
    format!("{mhz}.{khz:03}.{rem:03} MHz")
}

fn format_utc_hms(utc_secs_of_day: f64) -> String {
    let total = (utc_secs_of_day.max(0.0) as u64) % 86_400;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    format!("{h:02}:{m:02}:{s:02} UTC")
}

fn format_age(secs: u64) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else {
        format!("{}m{:02}s", secs / 60, secs % 60)
    }
}

/// PA temperature and supply voltage, for the radios that report them. The temperature
/// turns yellow within 5°C of its limit and red over it.
fn health_spans(snap: &UiSnapshot) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    if let Some(t) = snap.radio.pa_temp_c {
        let max = snap.max_pa_temp;
        let color = if max > 0.0 && t > max {
            Color::Red
        } else if max > 0.0 && t > max - 5.0 {
            Color::Yellow
        } else {
            Color::Gray
        };
        spans.push(Span::styled(format!(" PA:{t:.0}C"), Style::default().fg(color)));
    }
    if let Some(v) = snap.radio.supply_volts {
        spans.push(Span::styled(format!(" {v:.1}V"), Style::default().fg(Color::Gray)));
    }
    spans
}

fn render_top_bar(frame: &mut Frame, area: Rect, snap: &UiSnapshot, slim: bool) {
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .split(area);

    // Line 0: Station call/grid, Radio connection badge, Dial freq, Band, RF mode, Digital mode, S-meter/RX RMS
    let band = freq_to_band(snap.radio.dial_freq_hz);
    let digi_mode = mode_name(snap.digital_mode);
    let dial_str = format_freq_mhz(snap.radio.dial_freq_hz);

    let (conn_label, conn_style) = if snap.radio.connected {
        let name = if snap.radio.backend_name.is_empty() {
            "RADIO"
        } else {
            snap.radio.backend_name.as_str()
        };
        let label = if name.eq_ignore_ascii_case("TCI") {
            " TCI Connected ".to_string()
        } else {
            format!(" {name} ")
        };
        (
            label,
            Style::default()
                .fg(Color::Black)
                .bg(Color::Green)
                .add_modifier(Modifier::BOLD),
        )
    } else {
        (
            " Offline ".to_string(),
            Style::default()
                .fg(Color::White)
                .bg(Color::Red)
                .add_modifier(Modifier::BOLD),
        )
    };

    let meter_str = match snap.radio.s_meter_dbm {
        Some(dbm) => format!("S:{dbm:+.0}dBm RX:{:+.0}dB", snap.rx_rms_db),
        None => format!("RX:{:+.0}dB", snap.rx_rms_db),
    };

    let line0 = Line::from(vec![
        Span::styled(
            format!(" {} [{}] ", snap.my_call, snap.my_grid),
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
        Span::styled(if slim { String::new() } else { conn_label }, conn_style),
        Span::raw("  "),
        Span::styled(
            dial_str,
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
        Span::styled(
            format!("{band}"),
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
        Span::styled(
            if slim { String::new() } else { snap.radio.rf_mode.clone() },
            Style::default().fg(Color::Gray),
        ),
        Span::raw(" "),
        Span::styled(
            digi_mode,
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw("  "),
        Span::styled(if slim { String::new() } else { meter_str }, Style::default().fg(Color::Gray)),
    ]);
    frame.render_widget(
        Paragraph::new(line0).style(Style::default().bg(Color::Black)),
        rows[0],
    );

    // Line 1: Prominent status pills ([TX], [TX EN], [ARMED]/[DISARMED]) + optional TX power/SWR + status_msg
    let mut pills: Vec<Span> = Vec::new();
    pills.push(Span::raw(" "));

    if snap.radio.ptt {
        pills.push(Span::styled(
            "[TX]",
            Style::default()
                .fg(Color::White)
                .bg(Color::Red)
                .add_modifier(Modifier::BOLD),
        ));
    } else {
        pills.push(Span::styled(
            "[RX]",
            Style::default().fg(Color::DarkGray),
        ));
    }
    pills.push(Span::raw(" "));

    if snap.tx_enabled {
        pills.push(Span::styled(
            "[TX EN]",
            Style::default()
                .fg(Color::Black)
                .bg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ));
    } else {
        pills.push(Span::styled(
            "[TX OFF]",
            Style::default().fg(Color::DarkGray),
        ));
    }
    pills.push(Span::raw(" "));

    // Run replaces the queue pills: the queue is not called while it is on.
    if snap.run {
        pills.push(Span::styled(
            "[RUN]",
            Style::default()
                .fg(Color::Black)
                .bg(Color::Magenta)
                .add_modifier(Modifier::BOLD),
        ));
    }
    if !snap.run && snap.armed && snap.hunt {
        pills.push(Span::styled(
            "[HUNT]",
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ));
        pills.push(Span::raw(" "));
    }
    if snap.run {
    } else if snap.armed {
        pills.push(Span::styled(
            "[ARMED]",
            Style::default()
                .fg(Color::Black)
                .bg(Color::Green)
                .add_modifier(Modifier::BOLD),
        ));
    } else {
        pills.push(Span::styled(
            "[DISARMED]",
            Style::default().fg(Color::DarkGray),
        ));
    }

    pills.push(Span::raw(" "));
    if !snap.am_enabled {
        pills.push(Span::styled("[AM OFF]", Style::default().fg(Color::DarkGray)));
    } else if snap.answering.is_empty() {
        pills.push(Span::styled("[AM]", Style::default().fg(Color::Green)));
    } else {
        pills.push(Span::styled(
            format!("[AM:{}]", snap.answering.len()),
            Style::default().fg(Color::Black).bg(Color::Yellow).add_modifier(Modifier::BOLD),
        ));
    }

    if snap.auto_seq {
        pills.push(Span::raw(" "));
        pills.push(Span::styled(
            "[AUTO]",
            Style::default().fg(Color::Cyan),
        ));
    }
    if snap.hold_tx_freq {
        pills.push(Span::raw(" "));
        pills.push(Span::styled(
            "[HOLD]",
            Style::default().fg(Color::Yellow),
        ));
    }

    // Idle on RX the output meter reads 0.0W, so show the drive percent there instead.
    let idle_pct = snap
        .radio
        .tx_drive_pct
        .filter(|_| !snap.radio.ptt && snap.radio.tx_power_w.map_or(true, |w| w < 0.05));
    if let Some(drv) = snap.radio.tx_drive_pct.filter(|_| !slim && idle_pct.is_none()) {
        pills.push(Span::styled(
            format!("  DRV:{drv}%"),
            Style::default().fg(Color::Cyan),
        ));
    }
    if snap.radio.ptt {
        let pwr_str = snap
            .radio
            .tx_power_w
            .map(|w| format!("{w:.1}W"))
            .unwrap_or_else(|| "--W".to_string());
        pills.push(Span::raw("  "));
        pills.push(Span::styled(
            format!(" OUT:{pwr_str} "),
            Style::default()
                .fg(Color::Black)
                .bg(Color::LightYellow)
                .add_modifier(Modifier::BOLD),
        ));
        if let Some(swr) = snap.radio.tx_swr {
            let (swr_bg, swr_fg, alert) = if swr >= 2.5 {
                (Color::Red, Color::White, " HIGH SWR!")
            } else if swr >= 1.8 {
                (Color::Yellow, Color::Black, "")
            } else {
                (Color::Green, Color::Black, "")
            };
            pills.push(Span::raw(" "));
            pills.push(Span::styled(
                format!(" SWR:{swr:.2}:1{alert} "),
                Style::default()
                    .fg(swr_fg)
                    .bg(swr_bg)
                    .add_modifier(Modifier::BOLD),
            ));
        }
    } else {
        if let Some(p) = idle_pct {
            pills.push(Span::styled(
                format!("  OUT:{p}%"),
                Style::default().fg(Color::Cyan),
            ));
        } else if let Some(w) = snap.radio.tx_power_w {
            pills.push(Span::styled(
                format!("  OUT:{w:.1}W"),
                Style::default().fg(Color::Gray),
            ));
        }
        if let Some(swr) = snap.radio.tx_swr {
            let swr_color = if swr >= 2.5 {
                Color::Red
            } else if swr >= 1.8 {
                Color::Yellow
            } else {
                Color::Green
            };
            pills.push(Span::styled(
                format!(" SWR:{swr:.2}"),
                Style::default().fg(swr_color),
            ));
        }
    }

    if snap.max_tx_watts > 0.0 || snap.max_swr > 0.0 {
        pills.push(Span::styled(
            {
                // Show the second decimal only when the limit has one.
                let places = if (snap.max_swr * 10.0 - (snap.max_swr * 10.0).round()).abs() > 0.01 { 2 } else { 1 };
                format!("  LIM:{:.0}W/{:.*}", snap.max_tx_watts, places, snap.max_swr)
            },
            Style::default().fg(Color::DarkGray),
        ));
    }
    // Slim puts these on the timer line: this one is already full there.
    if !slim {
        pills.push(Span::raw(" "));
        pills.extend(health_spans(snap));
    }
    if snap.tx_lockout.is_some() {
        pills.push(Span::raw(" "));
        pills.push(Span::styled(
            " TX LOCKOUT (T to clear) ",
            Style::default()
                .fg(Color::White)
                .bg(Color::Red)
                .add_modifier(Modifier::BOLD),
        ));
    }

    if let Some(ref err) = snap.radio.last_error {
        pills.push(Span::raw("  "));
        pills.push(Span::styled(
            format!("ERR: {err}"),
            Style::default().fg(Color::LightRed),
        ));
    } else if let Some(ref msg) = snap.status_msg {
        pills.push(Span::raw("  "));
        pills.push(Span::styled(
            msg.clone(),
            Style::default().fg(Color::Yellow),
        ));
    }

    frame.render_widget(
        Paragraph::new(Line::from(pills)).style(Style::default().bg(Color::Black)),
        rows[1],
    );

    // Line 2: Live UTC clock + EVEN/ODD badge + Slot progress Gauge
    let health = if slim { health_spans(snap) } else { Vec::new() };
    let health_width: usize = health.iter().map(Span::width).sum();
    let clock_cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Length(22),
            Constraint::Min(10),
            Constraint::Length(health_width as u16),
        ])
        .split(rows[2]);
    frame.render_widget(Paragraph::new(Line::from(health)), clock_cols[2]);

    let parity_str = if snap.clock.is_even { "EVEN" } else { "ODD " };
    let parity_style = if snap.clock.is_even {
        Style::default()
            .fg(Color::Black)
            .bg(Color::Cyan)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default()
            .fg(Color::Black)
            .bg(Color::Magenta)
            .add_modifier(Modifier::BOLD)
    };

    let clock_line = Line::from(vec![
        Span::styled(
            format!(" {} ", format_utc_hms(snap.clock.utc_secs_of_day)),
            Style::default()
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(format!(" {parity_str} "), parity_style),
        Span::raw(" "),
    ]);
    frame.render_widget(Paragraph::new(clock_line), clock_cols[0]);

    let ratio = snap.clock.progress_ratio();
    let gauge_label = format!("{:.1}s / {:.1}s", snap.clock.elapsed_s, snap.clock.period_s);
    let gauge_color = if snap.radio.ptt {
        Color::Red
    } else if snap.tx_enabled && (snap.clock.is_even == snap.tx_even) {
        Color::Yellow
    } else {
        Color::Cyan
    };
    let gauge = Gauge::default()
        .gauge_style(Style::default().fg(gauge_color).bg(Color::DarkGray))
        .ratio(ratio)
        .label(gauge_label);
    frame.render_widget(gauge, clock_cols[1]);
}

fn freq_to_col(freq_hz: f32, width: usize) -> usize {
    if width <= 1 {
        return 0;
    }
    let span = (WATERFALL_MAX_HZ - WATERFALL_MIN_HZ).max(1.0);
    let norm = ((freq_hz - WATERFALL_MIN_HZ) / span).clamp(0.0, 1.0);
    (norm * (width - 1) as f32).round() as usize
}

fn waterfall_cell(intensity: u8) -> (char, Color) {
    match intensity {
        0..=20 => (' ', Color::DarkGray),
        21..=65 => ('░', Color::DarkGray),
        66..=115 => ('░', Color::Blue),
        116..=165 => ('▒', Color::Cyan),
        166..=215 => ('▓', Color::Yellow),
        _ => ('█', Color::Red),
    }
}

fn render_waterfall(frame: &mut Frame, area: Rect, snap: &UiSnapshot) {
    let rec_part = match snap.recommended_tx_freq_hz {
        Some(f) => format!("  Clear:{f:.0}Hz (r)"),
        None => String::new(),
    };
    let title = format!(
        " Waterfall ({:.0}-{:.0} Hz)  RX:{:.0}Hz  TX:{:.0}Hz{rec_part} ",
        WATERFALL_MIN_HZ, WATERFALL_MAX_HZ, snap.rx_freq_hz, snap.tx_freq_hz
    );
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::DarkGray))
        .title(Span::styled(
            title,
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let w = inner.width as usize;
    let mut lines: Vec<Line> = Vec::with_capacity(inner.height as usize);

    // Row 0: Frequency axis ticks (500, 1000, 1500, 2000, 2500 Hz) + RX/TX markers
    let mut axis_chars: Vec<char> = vec![' '; w];
    for tick_hz in [500.0f32, 1000.0, 1500.0, 2000.0, 2500.0] {
        let col = freq_to_col(tick_hz, w);
        let label = format!("{:.0}", tick_hz);
        let start = col.saturating_sub(label.len() / 2);
        for (i, ch) in label.chars().enumerate() {
            if start + i < w {
                axis_chars[start + i] = ch;
            }
        }
    }

    let rx_col = freq_to_col(snap.rx_freq_hz, w);
    let tx_col = freq_to_col(snap.tx_freq_hz, w);
    let rec_col = snap.recommended_tx_freq_hz.map(|f| freq_to_col(f, w));

    if inner.height >= 2 {
        // Dedicated axis line + dedicated marker strip so ticks and markers never collide
        let axis_str: String = axis_chars.into_iter().collect();
        lines.push(Line::from(Span::styled(
            axis_str,
            Style::default().fg(Color::Gray),
        )));

        let mut marker_spans: Vec<Span> = Vec::with_capacity(w);
        for x in 0..w {
            if x == rx_col && x == tx_col {
                marker_spans.push(Span::styled(
                    "◆",
                    Style::default()
                        .fg(Color::Yellow)
                        .add_modifier(Modifier::BOLD),
                ));
            } else if x == rx_col {
                marker_spans.push(Span::styled(
                    "▼",
                    Style::default()
                        .fg(Color::Green)
                        .add_modifier(Modifier::BOLD),
                ));
            } else if x == tx_col {
                marker_spans.push(Span::styled(
                    "▲",
                    Style::default()
                        .fg(Color::Red)
                        .add_modifier(Modifier::BOLD),
                ));
            } else if Some(x) == rec_col {
                marker_spans.push(Span::styled(
                    "◇",
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                ));
            } else {
                marker_spans.push(Span::styled("─", Style::default().fg(Color::DarkGray)));
            }
        }
        lines.push(Line::from(marker_spans));
    } else {
        // Ultra-compact fallback: overlay markers directly onto axis line
        let mut spans: Vec<Span> = Vec::with_capacity(w);
        for (x, ch) in axis_chars.into_iter().enumerate() {
            if x == rx_col {
                spans.push(Span::styled(
                    "▼",
                    Style::default()
                        .fg(Color::Green)
                        .add_modifier(Modifier::BOLD),
                ));
            } else if x == tx_col {
                spans.push(Span::styled(
                    "▲",
                    Style::default()
                        .fg(Color::Red)
                        .add_modifier(Modifier::BOLD),
                ));
            } else {
                spans.push(Span::styled(
                    ch.to_string(),
                    Style::default().fg(Color::Gray),
                ));
            }
        }
        lines.push(Line::from(spans));
    }

    // Remaining inner lines: scrolling waterfall rows (newest at top)
    let wf_rows = inner.height.saturating_sub(lines.len() as u16) as usize;
    for row_idx in 0..wf_rows {
        let mut spans: Vec<Span> = Vec::with_capacity(w);
        if let Some(bins) = snap.waterfall.get(row_idx) {
            let n_bins = bins.len();
            if n_bins > 0 {
                for x in 0..w {
                    let bin_idx = (x * n_bins / w).min(n_bins - 1);
                    let (ch, color) = waterfall_cell(bins[bin_idx]);
                    spans.push(Span::styled(ch.to_string(), Style::default().fg(color)));
                }
            }
        }
        lines.push(Line::from(spans));
    }

    frame.render_widget(Paragraph::new(lines), inner);
}

/// In Run mode, draw the status line at the top of `area` and return the rest.
fn run_status_row(frame: &mut Frame, area: Rect, snap: &UiSnapshot) -> Rect {
    if !snap.run || area.height < 2 {
        return area;
    }
    let style = Style::default().fg(Color::Magenta).add_modifier(Modifier::BOLD);
    let line = Paragraph::new(format!(" RUN {}", snap.run_status)).style(style);
    frame.render_widget(line, Rect { height: 1, ..area });
    Rect { y: area.y + 1, height: area.height - 1, ..area }
}

/// True when a pane that takes part in the main layout is collapsed.
fn collapsed_panes(snap: &UiSnapshot) -> bool {
    ["activity", "queue", "answering", "cqs", "tx"].iter().any(|n| {
        snap.collapsed.has(n)
            && match *n {
                "queue" | "cqs" => !snap.run,
                "answering" => snap.run || !snap.answering.is_empty(),
                _ => true,
            }
    })
}

/// The one-line bar a collapsed section leaves behind.
fn render_bar(frame: &mut Frame, area: Rect, snap: &UiSnapshot, name: &str) {
    let (title, pane) = match name {
        "activity" => (format!("Band Activity ({})", snap.decodes.len()), Some(Pane::BandActivity)),
        "queue" => (format!("Call Queue ({})", snap.queue_entries.len()), Some(Pane::Queue)),
        "answering" => (format!("Answering ({})", snap.answering.len()), Some(Pane::Answering)),
        "cqs" => {
            let what = if snap.hunt { "Heard" } else { "Recent CQs" };
            (format!("{what} ({})", snap.recent_cqs.len()), Some(Pane::RecentCqs))
        }
        "tx" => {
            let dx = if snap.dx_call.is_empty() { "---" } else { &snap.dx_call };
            (format!("QSO {dx} {}", snap.stage.label()), Some(Pane::TxMessages))
        }
        _ => ("Event Log".to_string(), None),
    };
    let focused = pane == Some(snap.focused);
    let style = if focused {
        Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::Gray).add_modifier(Modifier::BOLD)
    };
    let hint = if focused { "  (z opens)" } else { "" };
    frame.render_widget(Paragraph::new(format!("\u{25b8} {title}{hint}")).style(style), area);
}

/// Lay out the panes of one column: collapsed ones take a line each and the
/// open ones share the rest. `fixed` is the wanted height of the TX block.
fn render_column(frame: &mut Frame, area: Rect, snap: &UiSnapshot, names: &[&str], tx_h: u16, slim: bool) {
    let open = names.iter().filter(|n| !snap.collapsed.has(n)).count();
    let constraints: Vec<Constraint> = names
        .iter()
        .map(|n| match *n {
            _ if snap.collapsed.has(n) => Constraint::Length(1),
            // On a short screen the QSO block takes a share, so the lists keep some room.
            "tx" if open > 1 => Constraint::Length(if area.height >= 22 { tx_h } else { area.height * 2 / 5 }),
            "answering" if open > 1 && !snap.run => Constraint::Length(am_panel_height(snap)),
            _ => Constraint::Fill(1),
        })
        .collect();
    let rows = Layout::default().direction(Direction::Vertical).constraints(constraints).split(area);
    for (name, row) in names.iter().zip(rows.iter()) {
        match *name {
            _ if snap.collapsed.has(name) => render_bar(frame, *row, snap, name),
            "activity" => render_band_activity(frame, *row, snap, slim),
            "queue" => render_queue_panel(frame, *row, snap),
            "answering" => render_answering_panel(frame, *row, snap),
            "cqs" => render_recent_cqs_panel(frame, *row, snap, slim),
            _ => render_tx_panel(frame, *row, snap, slim),
        }
    }
}

/// The main area with something collapsed. A column with nothing open gives its
/// width to the other, and its bars go underneath.
fn render_collapsed(frame: &mut Frame, area: Rect, snap: &UiSnapshot, tx_h: u16, slim: bool) {
    let mut left = vec!["activity"];
    let mut right: Vec<&str> = Vec::new();
    let mut area = area;
    // Slim puts the QSO block across the top; full keeps it in the right column.
    if slim {
        let h = if snap.collapsed.has("tx") { 1 } else { tx_h.min(area.height) };
        render_column(frame, Rect { height: h, ..area }, snap, &["tx"], tx_h, slim);
        area = Rect { y: area.y + h, height: area.height.saturating_sub(h), ..area };
    } else {
        right.push("tx");
    }
    if snap.run {
        right.push("answering");
    } else {
        right.push("queue");
        if !snap.answering.is_empty() && snap.am_enabled {
            right.push("answering");
        }
        right.push("cqs");
    }
    let is_open = |names: &[&str]| names.iter().any(|n| !snap.collapsed.has(n));
    if is_open(&left) && is_open(&right) {
        let share = if slim { 42 } else { 52 };
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(share), Constraint::Percentage(100 - share)])
            .split(area);
        render_column(frame, cols[0], snap, &left, tx_h, slim);
        render_column(frame, cols[1], snap, &right, tx_h, slim);
    } else if is_open(&right) {
        right.append(&mut left);
        render_column(frame, area, snap, &right, tx_h, slim);
    } else {
        left.append(&mut right);
        render_column(frame, area, snap, &left, tx_h, slim);
    }
}

/// Slim, stacked layout for narrow (portrait phone) terminals: compact header, a
/// one-row waterfall strip, the Active QSO block, and below it Band Activity with
/// the Call Queue stacked over Recent CQs on its right. The footer is always visible.
fn render_slim(frame: &mut Frame, area: Rect, snap: &UiSnapshot) {
    let tall = area.height >= 30;
    let log_h = match (tall, snap.collapsed.has("log")) {
        (false, _) => 0,
        (true, true) => 1,
        (true, false) => 4,
    };
    let tx_h = if area.height >= 24 { 11 } else { 8 };
    let root = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),     // compact status header + slot gauge
            Constraint::Length(1),     // one-row waterfall strip
            Constraint::Length(tx_h),  // Active QSO & TX
            Constraint::Min(4),        // Band Activity | Queue over Recent CQs
            Constraint::Length(log_h), // short event log (tall screens only)
            Constraint::Length(1),     // footer
        ])
        .split(area);

    render_top_bar(frame, root[0], snap, true);
    render_waterfall_strip(frame, root[1], snap);
    // Collapsing a pane lays the space below the header out again.
    if collapsed_panes(snap) {
        let area = Rect { height: root[2].height + root[3].height, ..root[2] };
        let area = run_status_row(frame, area, snap);
        render_collapsed(frame, area, snap, tx_h, true);
    } else {
        let tx_area = run_status_row(frame, root[2], snap);
        // Active QSO block; the answering machine sits to its right while callers wait.
        // In Run mode it takes the whole right column instead.
        if !snap.run && am_panel_height(snap) > 0 {
            let top = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([Constraint::Min(34), Constraint::Percentage(40)])
                .split(tx_area);
            render_tx_panel(frame, top[0], snap, true);
            render_answering_panel(frame, top[1], snap);
        } else {
            render_tx_panel(frame, tx_area, snap, true);
        }
        // Lower area: Band Activity on the left, Call Queue over Recent CQs on the right.
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(42), Constraint::Percentage(58)])
            .split(root[3]);
        render_band_activity(frame, cols[0], snap, true);
        if snap.run {
            render_answering_panel(frame, cols[1], snap);
        } else {
        let right = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
            .split(cols[1]);
        render_queue_panel(frame, right[0], snap);
        render_recent_cqs_panel(frame, right[1], snap, true);
        }
    }
    if log_h == 1 {
        render_bar(frame, root[4], snap, "log");
    } else if log_h > 1 {
        render_event_log(frame, root[4], snap);
    }
    render_footer(frame, root[5], snap, true);
}

/// One-row waterfall: RX (▼), TX (▲) and clear-frequency (◇) markers on a frequency line.
fn render_waterfall_strip(frame: &mut Frame, area: Rect, snap: &UiSnapshot) {
    let w = area.width as usize;
    if w == 0 {
        return;
    }
    let rx = freq_to_col(snap.rx_freq_hz, w);
    let tx = freq_to_col(snap.tx_freq_hz, w);
    let rec = snap.recommended_tx_freq_hz.map(|f| freq_to_col(f, w));
    let spans: Vec<Span> = (0..w)
        .map(|x| {
            let bold = Modifier::BOLD;
            if x == rx && x == tx {
                Span::styled("◆", Style::default().fg(Color::Yellow).add_modifier(bold))
            } else if x == rx {
                Span::styled("▼", Style::default().fg(Color::Green).add_modifier(bold))
            } else if x == tx {
                Span::styled("▲", Style::default().fg(Color::Red).add_modifier(bold))
            } else if Some(x) == rec {
                Span::styled("◇", Style::default().fg(Color::Cyan).add_modifier(bold))
            } else {
                Span::styled("─", Style::default().fg(Color::DarkGray))
            }
        })
        .collect();
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn render_main_area(frame: &mut Frame, area: Rect, snap: &UiSnapshot) {
    if collapsed_panes(snap) {
        render_collapsed(frame, area, snap, 10, false);
        return;
    }
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(52), Constraint::Percentage(48)])
        .split(area);

    render_band_activity(frame, cols[0], snap, false);

    let tx_h = if cols[1].height >= 22 {
        Constraint::Length(10)
    } else {
        Constraint::Percentage(40)
    };
    // Run mode: just the QSO and the callers waiting for one.
    if snap.run {
        let right = Layout::default()
            .direction(Direction::Vertical)
            .constraints([tx_h, Constraint::Min(4)])
            .split(cols[1]);
        render_tx_panel(frame, right[0], snap, false);
        render_answering_panel(frame, right[1], snap);
        return;
    }
    let right_stack = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            tx_h,
            Constraint::Percentage(32),
            Constraint::Length(am_panel_height(snap)),
            Constraint::Min(4),
        ])
        .split(cols[1]);

    render_tx_panel(frame, right_stack[0], snap, false);
    render_queue_panel(frame, right_stack[1], snap);
    render_answering_panel(frame, right_stack[2], snap);
    render_recent_cqs_panel(frame, right_stack[3], snap, false);
}

fn pane_block(title: String, focused: bool) -> Block<'static> {
    let border_style = if focused {
        Style::default().fg(Color::Cyan)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    let title_style = if focused {
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::Gray)
    };
    Block::default()
        .borders(Borders::ALL)
        .border_style(border_style)
        .title(Span::styled(title, title_style))
}

fn decode_row_style(kind: DecodeKind) -> Style {
    match kind {
        DecodeKind::Cq => Style::default().fg(Color::Green),
        DecodeKind::QueuedMatch => Style::default()
            .fg(Color::Yellow)
            .add_modifier(Modifier::BOLD),
        DecodeKind::DirectedToMe => Style::default()
            .fg(Color::LightRed)
            .add_modifier(Modifier::BOLD),
        DecodeKind::MyTx => Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD),
        DecodeKind::WorkedBefore => Style::default().fg(Color::DarkGray),
        DecodeKind::Normal => Style::default().fg(Color::White),
    }
}

/// True if `call` appears as a callsign token in `message` (ignores `<...>` hash brackets).
fn message_involves(message: &str, call: &str) -> bool {
    message
        .split_whitespace()
        .any(|t| t.trim_matches(|c| c == '<' || c == '>').eq_ignore_ascii_case(call))
}

fn render_band_activity(frame: &mut Frame, area: Rect, snap: &UiSnapshot, slim: bool) {
    let focused = snap.focused == Pane::BandActivity;
    let block = pane_block(format!(" Band Activity ({}) ", snap.decodes.len()), focused);
    let full_inner = block.inner(area);
    frame.render_widget(block, area);
    let (area, helper_area) = if snap.show_helpers && full_inner.height >= 4 {
        (
            Rect { height: full_inner.height - 1, ..full_inner },
            Some(Rect { y: full_inner.y + full_inner.height - 1, height: 1, ..full_inner }),
        )
    } else {
        (full_inner, None)
    };

    // Slim view keeps only the time and the message.
    let mut head_cells = vec![Cell::from(if slim { "mm:ss" } else { "UTC" })];
    if !slim {
        head_cells.push(Cell::from("dB"));
        head_cells.push(Cell::from("DT"));
        head_cells.push(Cell::from("Freq"));
    }
    head_cells.push(Cell::from("Message"));
    let header = Row::new(head_cells)
    .style(
        Style::default()
            .fg(Color::Gray)
            .add_modifier(Modifier::BOLD),
    );

    // Station currently in the QSO cycle (active QSO DX, else active queue target).
    let target = if !snap.dx_call.is_empty() {
        Some(snap.dx_call.as_str())
    } else {
        snap.active_queue_call.as_deref()
    };
    let rows: Vec<Row> = snap
        .decodes
        .iter()
        .map(|d| {
            let in_cycle = target.is_some_and(|t| message_involves(&d.message, t));
            let style = if in_cycle {
                decode_row_style(d.kind).bg(Color::Blue).add_modifier(Modifier::BOLD)
            } else {
                decode_row_style(d.kind)
            };
            let utc = if slim && d.utc_hhmmss.len() >= 6 {
                format!("{}:{}", &d.utc_hhmmss[2..4], &d.utc_hhmmss[4..6])
            } else {
                d.utc_hhmmss.clone()
            };
            let mut cells = vec![Cell::from(utc)];
            if !slim {
                cells.push(Cell::from(format!("{:+3}", d.snr_db)));
                cells.push(Cell::from(format!("{:4.1}", d.dt_s)));
                cells.push(Cell::from(format!("{:4.0}", d.freq_hz)));
            }
            cells.push(Cell::from(d.message.clone()));
            Row::new(cells).style(style)
        })
        .collect();

    let widths: Vec<Constraint> = if slim {
        vec![Constraint::Length(5), Constraint::Min(12)]
    } else {
        vec![
            Constraint::Length(6),
            Constraint::Length(4),
            Constraint::Length(5),
            Constraint::Length(5),
            Constraint::Min(12),
        ]
    };
    let table = Table::new(rows, widths)
    .header(header)
    .row_highlight_style(outline_style(focused))
    .highlight_symbol("\u{25b6} ");

    let mut state = TableState::default();
    if !snap.decodes.is_empty() {
        let sel = snap.decode_sel.min(snap.decodes.len() - 1);
        state.select(Some(sel));
    }
    frame.render_stateful_widget(table, area, &mut state);
    mark_row_end(frame, area, 1 + state.selected().unwrap_or(0).saturating_sub(state.offset()), !snap.decodes.is_empty(), focused);
    if let Some(h) = helper_area {
        let line = Line::from(vec![
            Span::styled("g/G:Top/Bot", Style::default().fg(Color::Gray)),
            Span::raw("  "),
            Span::styled("X X:Clear", Style::default().fg(Color::Red)),
            Span::raw("  "),
            Span::styled("\u{2192}:Caller \u{2190}:Target", Style::default().fg(Color::Yellow)),
            Span::raw("  "),
            Span::styled("Enter:Call", Style::default().fg(Color::Yellow)),
        ]);
        frame.render_widget(Paragraph::new(line), h);
    }
}

fn render_tx_panel(frame: &mut Frame, area: Rect, snap: &UiSnapshot, slim: bool) {
    let focused = snap.focused == Pane::TxMessages;
    let block = pane_block(" Active QSO & TX Sequencer ".to_string(), focused);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let show_helper = inner.height >= 3;
    let hdr_h: u16 = if slim && inner.height >= 9 { 2 } else { 1 };
    let chunks = if show_helper {
        Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(hdr_h),
                Constraint::Min(1),
                Constraint::Length(1),
            ])
            .split(inner)
    } else {
        Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Length(hdr_h), Constraint::Min(1)])
            .split(inner)
    };

    let dx_call = if snap.dx_call.is_empty() {
        "---"
    } else {
        snap.dx_call.as_str()
    };
    let dx_grid = if snap.dx_grid.is_empty() {
        "----"
    } else {
        snap.dx_grid.as_str()
    };
    let sent = format_snr(snap.rst_sent);
    let rcvd = snap
        .rst_rcvd
        .map(format_snr)
        .unwrap_or_else(|| "---".to_string());
    let slot_str = if snap.tx_even { "EVEN" } else { "ODD" };
    let hold_str = if snap.hold_tx_freq { " [HOLD]" } else { "" };

    let header_line = Line::from(vec![
        Span::styled("DX: ", Style::default().fg(Color::Gray)),
        Span::styled(
            format!("{dx_call} [{dx_grid}]"),
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw("  "),
        Span::styled("Stage: ", Style::default().fg(Color::Gray)),
        Span::styled(
            snap.stage.label(),
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw("  "),
        Span::styled(
            format!("Sent: {sent} Rcvd: {rcvd}"),
            Style::default().fg(Color::White),
        ),
        Span::raw("  "),
        Span::styled(
            format!("Slot: {slot_str}  TX: {:.0}Hz{hold_str}", snap.tx_freq_hz),
            Style::default().fg(Color::Gray),
        ),
    ]);
    let header_text: Vec<Line> = if hdr_h == 2 {
        vec![
            Line::from(vec![
                Span::styled("DX: ", Style::default().fg(Color::Gray)),
                Span::styled(
                    format!("{dx_call} [{dx_grid}]"),
                    Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD),
                ),
                Span::raw("  "),
                Span::styled(
                    snap.stage.label(),
                    Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD),
                ),
            ]),
            Line::from(vec![
                Span::styled(format!("{sent}/{rcvd} "), Style::default().fg(Color::White)),
                Span::styled(
                    format!("{slot_str} TX:{:.0}Hz{hold_str}", snap.tx_freq_hz),
                    Style::default().fg(Color::Gray),
                ),
            ]),
        ]
    } else {
        vec![header_line.clone()]
    };
    if let Some(b) = &snap.logged_banner {
        let qrz = match b.qrz {
            QrzStatus::Off => "",
            QrzStatus::Pending => " QRZ \u{2026}",
            QrzStatus::Ok => " QRZ \u{2714}",
            QrzStatus::Failed => " QRZ \u{2718}fail",
        };
        let grid = if b.grid.is_empty() { String::new() } else { format!(" [{}]", b.grid) };
        let text = format!(
            " \u{2714} QSO LOGGED {}{} {} {} {}/{}{} ",
            b.call, grid, b.band, b.mode, b.rst_sent, b.rst_rcvd, qrz
        );
        frame.render_widget(
            Paragraph::new(text).style(
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Green)
                    .add_modifier(Modifier::BOLD),
            ),
            chunks[0],
        );
    } else {
        frame.render_widget(Paragraph::new(header_text), chunks[0]);
    }

    let items: Vec<ListItem> = TxSlot::ALL
        .iter()
        .map(|slot| {
            let is_active = *slot == snap.active_tx;
            let radio = if is_active { "(*)" } else { "( )" };
            let msg = &snap.tx_messages[slot.index()];
            let style = if is_active && snap.tx_enabled {
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD)
            } else if is_active {
                Style::default()
                    .fg(Color::Green)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::White)
            };
            ListItem::new(Line::from(vec![
                Span::styled(format!("{radio} {} ", slot.label()), style),
                Span::styled(msg.clone(), style),
            ]))
        })
        .collect();

    let list = List::new(items).highlight_style(outline_style(focused))
    .highlight_symbol("\u{25b6} ");
    let mut state = ListState::default();
    state.select(Some(snap.tx_sel.min(5)));
    frame.render_stateful_widget(list, chunks[1], &mut state);
    mark_row_end(frame, chunks[1], state.selected().unwrap_or(0).saturating_sub(state.offset()), true, focused);

    if show_helper {
        let turns_label = if snap.tx_turn_limit == 0 {
            "Off".to_string()
        } else if !snap.dx_call.is_empty() {
            format!("{}/{}", snap.qso_step_attempts, snap.tx_turn_limit)
        } else {
            format!("{}", snap.tx_turn_limit)
        };
        let key_style = Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD);
        let helper = Line::from(vec![
            Span::styled("d", Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)),
            Span::raw(":Drop QSO  "),
            Span::styled("n", key_style),
            Span::raw(format!(":Turns({turns_label})  ")),
            Span::styled("E", key_style),
            Span::raw(":Slot  "),
            Span::styled("f", key_style),
            Span::raw(":Hold  "),
            Span::styled("r", key_style),
            Span::raw(":ClearTX"),
        ]);
        let helper = if slim {
            Line::from(vec![
                Span::styled("d", Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)),
                Span::raw(":Drop "),
                Span::styled("n", key_style),
                Span::raw(format!(":Turns({turns_label}) ")),
                Span::styled("E", key_style),
                Span::raw(":Slot "),
                Span::styled("r", key_style),
                Span::raw(":Clr"),
            ])
        } else {
            helper
        };
        frame.render_widget(
            Paragraph::new(helper).style(Style::default().fg(Color::Gray)),
            chunks[2],
        );
    }
}

/// Selection look: an outline instead of a filled highlight. Focused panes get a bold,
/// underlined row between `\u{25b6}` and `\u{25c0}` markers; unfocused panes keep just the markers.
pub(crate) fn outline_style(focused: bool) -> Style {
    if focused {
        Style::default().add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
    } else {
        Style::default()
    }
}

/// Draw the closing `\u{25c0}` marker on the selected row (`row` is relative to `area`).
fn mark_row_end(frame: &mut Frame, area: Rect, row: usize, has_rows: bool, focused: bool) {
    if !has_rows || area.width < 4 {
        return;
    }
    let y = area.y + row as u16;
    if y >= area.y + area.height {
        return;
    }
    let x = area.x + area.width - 1;
    let underline = if focused { Modifier::UNDERLINED } else { Modifier::empty() };
    let style = if focused {
        Style::default().add_modifier(Modifier::BOLD | underline)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    if let Some(cell) = frame.buffer_mut().cell_mut((x, y)) {
        if cell.symbol() == " " {
            cell.set_symbol("\u{25c0}");
            cell.set_style(style);
        }
    }
}

/// Height of the answering-machine panel: hidden (0) when nobody is waiting.
fn am_panel_height(snap: &UiSnapshot) -> u16 {
    if !snap.am_enabled || snap.answering.is_empty() {
        return 0;
    }
    let rows = snap.answering.len().min(4) as u16;
    2 + rows + u16::from(snap.show_helpers)
}

/// Callers that rang us while we were busy; answered before the call queue.
fn render_answering_panel(frame: &mut Frame, area: Rect, snap: &UiSnapshot) {
    if area.height < 3 || (snap.answering.is_empty() && !snap.run) {
        return;
    }
    let focused = snap.focused == Pane::Answering;
    let block = pane_block({
        let n = snap.answering.len();
        match (area.width < 34, snap.run) {
            (false, _) => format!(" \u{260e} Answering Machine ({n}) {} ", snap.am_order),
            (true, true) => format!(" \u{260e} Answering ({n}) {} ", snap.am_order),
            (true, false) => format!(" \u{260e} Answering Machine ({n}) "),
        }
    }, focused)
        .border_style(Style::default().fg(if focused { Color::Cyan } else { Color::Magenta }));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if snap.answering.is_empty() {
        let note = if snap.am_enabled { "no callers waiting" } else { "off (W turns it on)" };
        frame.render_widget(Paragraph::new(note).style(Style::default().fg(Color::DarkGray)), inner);
        return;
    }
    let helper = snap.show_helpers && inner.height >= 2;
    let list_area = Rect { height: inner.height - u16::from(helper), ..inner };
    let narrow = inner.width < 30;
    let items: Vec<ListItem> = snap
        .answering
        .iter()
        .map(|r| {
            if narrow {
                // Compact row for the slim view: call, SNR, count, age.
                return ListItem::new(Line::from(vec![
                    Span::styled(format!("{:<8}", r.call), Style::default().fg(Color::Magenta).add_modifier(Modifier::BOLD)),
                    Span::styled(format!("{:+3}", r.snr), Style::default().fg(Color::White)),
                    Span::styled(if r.worked { " B4" } else { "" }, Style::default().fg(Color::LightRed).add_modifier(Modifier::BOLD)),
                    Span::styled(format!(" x{}", r.count), Style::default().fg(Color::Gray)),
                    Span::styled(
                    format!(" {}{}", format_age(r.age_s), if r.tried { " tried" } else { "" }),
                    Style::default().fg(Color::Gray),
                ),
                ]));
            }
            ListItem::new(Line::from(vec![
                Span::styled(format!("{:<9}", r.call), Style::default().fg(Color::Magenta).add_modifier(Modifier::BOLD)),
                Span::styled(format!(" {:<5}", r.kind), Style::default().fg(Color::Yellow)),
                Span::styled(format!(" {:+3}dB", r.snr), Style::default().fg(Color::White)),
                Span::styled(if r.worked { " B4" } else { "" }, Style::default().fg(Color::LightRed).add_modifier(Modifier::BOLD)),
                Span::styled(format!(" x{}", r.count), Style::default().fg(Color::Gray)),
                Span::styled(
                    format!(" {}{}", format_age(r.age_s), if r.tried { " tried" } else { "" }),
                    Style::default().fg(Color::Gray),
                ),
            ]))
        })
        .collect();
    let list = List::new(items).highlight_style(outline_style(focused))
    .highlight_symbol("\u{25b6} ");
    let mut state = ListState::default();
    state.select(Some(snap.am_sel.min(snap.answering.len() - 1)));
    frame.render_stateful_widget(list, list_area, &mut state);
    mark_row_end(frame, list_area, state.selected().unwrap_or(0).saturating_sub(state.offset()), true, focused);
    if helper {
        let h = Rect { y: inner.y + inner.height - 1, height: 1, ..inner };
        let line = if narrow {
            Line::from(vec![
                Span::styled("Enter:Ans", Style::default().fg(Color::Yellow)),
                Span::raw(" "),
                Span::styled("x:Del", Style::default().fg(Color::Gray)),
                Span::raw(" "),
                Span::styled("o:Order m:Max", Style::default().fg(Color::Gray)),
            ])
        } else {
            Line::from(vec![
            Span::styled("Enter:Answer now", Style::default().fg(Color::Yellow)),
            Span::raw("  "),
            Span::styled("x:Remove", Style::default().fg(Color::Gray)),
            Span::raw("  "),
            Span::styled("X X:Clear", Style::default().fg(Color::Red)),
            Span::raw("  "),
            Span::styled("o:Order m:Max", Style::default().fg(Color::Gray)),
            ])
        };
        frame.render_widget(Paragraph::new(line), h);
    }
}

/// US state or DX country for a grid, padded to `width`; blank if unknown.
fn region_cell(grid: Option<&str>) -> Span<'static> {
    let code = grid.and_then(crate::region::region_for_grid).unwrap_or("");
    Span::styled(format!(" {code:<3}"), Style::default().fg(Color::Magenta))
}

fn render_queue_panel(frame: &mut Frame, area: Rect, snap: &UiSnapshot) {
    let focused = snap.focused == Pane::Queue;

    let mut title = format!(" FT8 Call Queue ({})", snap.queue_entries.len());
    if let Some(ref active) = snap.active_queue_call {
        if snap.tx_turn_limit > 0 {
            title.push_str(&format!(
                " | Active: {} {}/{}",
                active, snap.active_tx_turns, snap.tx_turn_limit
            ));
        } else {
            title.push_str(&format!(" | Active: {}", active));
        }
    }
    if snap.queue_hidden > 0 {
        title.push_str(&format!(" | {} on other bands", snap.queue_hidden));
    }
    if !snap.levers.is_empty() {
        let levers_str: Vec<String> = snap
            .levers
            .iter()
            .map(|(k, w)| format!("{k}={w}"))
            .collect();
        title.push_str(&format!(" | Levers: {}", levers_str.join(" ")));
        if snap.queue_sort != QueueSort::Lever && snap.queue_sort_then != Some(QueueSort::Lever) {
            title.push_str(" (inactive: sort 7)");
        }
    }
    title.push(' ');

    let block = pane_block(title, focused);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.height < 2 {
        return;
    }
    // Two bottom rows when there's room: sort/clear row + removal-rule row.
    let footer_rows: u16 = if !snap.show_helpers {
        0
    } else if inner.height >= 5 {
        2
    } else {
        1
    };
    let list_area = Rect { height: inner.height - footer_rows, ..inner };
    let footer_area = Rect { y: inner.y + inner.height - 1, height: 1, ..inner };
    if footer_rows == 2 {
        let rules_area = Rect { y: inner.y + inner.height - 2, height: 1, ..inner };
        let rules = Line::from(vec![
            Span::styled(
                format!("m:Remove after {}", fmt_max_calls(snap.queue_max_calls)),
                Style::default().fg(Color::Gray),
            ),
            Span::raw("  "),
            Span::styled(
                format!("t:Unheard {}", fmt_expire(snap.queue_expire_s)),
                Style::default().fg(Color::Gray),
            ),
            Span::raw("  "),
            Span::styled("x:Remove selected", Style::default().fg(Color::Red)),
            Span::raw("  "),
            Span::styled(
                format!("b:{}", if snap.single_band { "Single" } else { "Multi" }),
                Style::default().fg(Color::Gray),
            ),
        ]);
        frame.render_widget(Paragraph::new(rules), rules_area);
    }

    // Bottom row: current sort (key opens the full list) + clear.
    let footer: Vec<Span> = vec![
        Span::styled("s:Sort ", Style::default().fg(Color::Gray)),
        Span::styled(
            match snap.queue_sort_then {
                Some(then) => format!("{}+{}", snap.queue_sort.label(), then.label()),
                None => snap.queue_sort.label().to_string(),
            },
            Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD),
        ),
        Span::raw("  "),
        Span::styled("X:Clear", Style::default().fg(Color::Red)),
    ];
    if footer_rows > 0 {
        frame.render_widget(Paragraph::new(Line::from(footer)), footer_area);
    }

    if snap.queue_entries.is_empty() {
        let empty = Paragraph::new(" (queue empty — press 'a' to add call or :add CALL)")
            .style(Style::default().fg(Color::DarkGray));
        frame.render_widget(empty, list_area);
        return;
    }

    let items: Vec<ListItem> = snap
        .queue_entries
        .iter()
        .enumerate()
        .map(|(idx, (key, entry))| {
            let is_active = snap.active_queue_call.as_deref() == Some(entry.call.as_str());
            let note_part = if entry.note.is_empty() {
                String::new()
            } else {
                format!(" ({})", entry.note)
            };
            let call_style = if is_active {
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD)
            };
            ListItem::new(Line::from(vec![
                // Single-band view drops the tag to save room.
                Span::styled(
                    if snap.single_band { String::new() } else { format!("[{}] ", key.label()) },
                    Style::default().fg(Color::Cyan),
                ),
                Span::styled(format!("{:<6}", entry.call), call_style),
                Span::styled(note_part, Style::default().fg(Color::Gray)),
                region_cell(entry.grid.as_deref()),
                Span::styled(
                    if snap.queue_wanted.is_empty() {
                        String::new()
                    } else {
                        format!(" {:<3}", snap.queue_wanted.get(idx).copied().flatten().unwrap_or(""))
                    },
                    Style::default().fg(Color::Green).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!(" [{}]", entry.attempts),
                    Style::default().fg(Color::DarkGray),
                ),
                Span::styled(
                    format!(
                        " {}",
                        entry
                            .last_snr
                            .map(|s| {
                                // The Wanted mark takes the room of the unit.
                                let unit = if snap.queue_wanted.is_empty() { "dB" } else { "" };
                                format!("{s:+}{unit}")
                            })
                            .unwrap_or_else(|| "--dB".into())
                    ),
                    Style::default().fg(Color::White),
                ),
                Span::styled(
                    format!(
                        " {}",
                        snap.queue_dist_km
                            .get(idx)
                            .copied()
                            .flatten()
                            .map(|d| snap.units.distance(d))
                            .unwrap_or_else(|| format!("--{}", snap.units.suffix()))
                    ),
                    Style::default().fg(Color::Cyan),
                ),
            ]))
        })
        .collect();

    let list = List::new(items).highlight_style(outline_style(focused))
    .highlight_symbol("\u{25b6} ");
    let mut state = ListState::default();
    state.select(Some(snap.queue_sel.min(snap.queue_entries.len() - 1)));
    frame.render_stateful_widget(list, list_area, &mut state);
    mark_row_end(frame, list_area, state.selected().unwrap_or(0).saturating_sub(state.offset()), true, focused);
}

/// Human text for a retention duration in seconds (0 = unlimited).
pub fn fmt_max_calls(n: u32) -> String {
    if n == 0 { "never".into() } else { format!("{n} calls") }
}

pub fn fmt_expire(secs: u64) -> String {
    if secs == 0 { "never".into() } else { fmt_retention(secs) }
}

pub fn fmt_retention(secs: u64) -> String {
    match secs {
        0 => "unlimited".into(),
        s if s % 3600 == 0 => format!("{}h", s / 3600),
        s if s % 60 == 0 => format!("{}m", s / 60),
        s => format!("{s}s"),
    }
}

fn render_recent_cqs_panel(frame: &mut Frame, area: Rect, snap: &UiSnapshot, slim: bool) {
    let focused = snap.focused == Pane::RecentCqs;
    let title = if snap.hunt { "Heard" } else { "Recent CQs" };
    let block = pane_block(format!(" {title} ({}) ", snap.recent_cqs.len()), focused);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.height < 2 {
        return;
    }
    let helper_rows: u16 = if snap.show_helpers { 1 } else { 0 };
    let list_area = Rect { height: inner.height - helper_rows, ..inner };
    let footer_area = Rect { y: inner.y + inner.height - 1, height: 1, ..inner };

    // Bottom bar: hide-logged toggle + retention duration.
    let on = snap.hide_logged;
    let footer = Line::from(vec![
        Span::styled(
            format!("h:Hide logged [{}]", if on { "ON" } else { "off" }),
            if on {
                Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::Gray)
            },
        ),
        Span::raw("  "),
        Span::styled(
            format!("[/]:Keep {}", fmt_retention(snap.cq_ttl_s)),
            Style::default().fg(Color::Gray),
        ),
        Span::raw("  "),
        Span::styled("\u{2192}:Add \u{2190}:Del +:All", Style::default().fg(Color::Yellow)),
        Span::raw("  "),
        Span::styled("a:Manual", Style::default().fg(Color::Gray)),
    ]);
    if snap.show_helpers {
        frame.render_widget(Paragraph::new(footer), footer_area);
    }

    if snap.recent_cqs.is_empty() {
        let msg = if snap.hide_logged {
            " (no CQs to show — logged stations hidden)"
        } else {
            " (no CQs heard yet)"
        };
        let empty = Paragraph::new(msg).style(Style::default().fg(Color::DarkGray));
        frame.render_widget(empty, list_area);
        return;
    }

    let now = Instant::now();
    let items: Vec<ListItem> = snap
        .recent_cqs
        .iter()
        .map(|cq| {
            let grid = cq.grid.as_deref().unwrap_or("----");
            let age_s = now.saturating_duration_since(cq.last_seen).as_secs();
            let age_str = format_age(age_s);
            let base_style = if cq.worked_today {
                Style::default().fg(Color::DarkGray)
            } else {
                Style::default().fg(Color::Green)
            };
            // A message without a grid can still be placed if the queue knows the station's.
            let known_grid = cq.grid.as_deref().or_else(|| {
                snap.queue_entries
                    .iter()
                    .find(|(_, e)| e.call.eq_ignore_ascii_case(&cq.call))
                    .and_then(|(_, e)| e.grid.as_deref())
            });
            let mut spans = vec![
                Span::styled(
                    format!("{:<8}", cq.call),
                    base_style.add_modifier(Modifier::BOLD),
                ),
                region_cell(known_grid),
                Span::styled(
                    // Slim view keeps three letters of the directive.
                    {
                        let d = cq.directive.as_deref().unwrap_or("");
                        if slim { format!(" {d:<3.3}") } else { format!(" {d:<4}") }
                    },
                    Style::default().fg(Color::Magenta).add_modifier(Modifier::BOLD),
                ),
                // Slim view drops the grid to save width.
                Span::styled(
                    if slim { String::new() } else { format!(" {:<4}", grid) },
                    Style::default().fg(Color::Gray),
                ),
                Span::styled(
                    format!(" {:+3}dB", cq.snr),
                    Style::default().fg(Color::White),
                ),
                Span::styled(
                    format!(" {:4.0}Hz", cq.df),
                    Style::default().fg(Color::Cyan),
                ),
                Span::styled(format!(" {:>5}", age_str), Style::default().fg(Color::Gray)),
            ];
            if snap
                .queue_entries
                .iter()
                .any(|(_, e)| e.call.eq_ignore_ascii_case(&cq.call))
            {
                spans.push(Span::styled(
                    if slim { " Q" } else { " [Q]" },
                    Style::default()
                        .fg(Color::Yellow)
                        .add_modifier(Modifier::BOLD),
                ));
            }
            if cq.worked_today {
                spans.push(Span::styled(
                    if slim { " B4" } else { " [B4]" },
                    Style::default()
                        .fg(Color::DarkGray)
                        .add_modifier(Modifier::BOLD),
                ));
            }
            ListItem::new(Line::from(spans))
        })
        .collect();

    let list = List::new(items).highlight_style(outline_style(focused))
    .highlight_symbol("\u{25b6} ");
    let mut state = ListState::default();
    state.select(Some(snap.cq_sel.min(snap.recent_cqs.len() - 1)));
    frame.render_stateful_widget(list, list_area, &mut state);
    mark_row_end(frame, list_area, state.selected().unwrap_or(0).saturating_sub(state.offset()), true, focused);
}

fn render_event_log(frame: &mut Frame, area: Rect, snap: &UiSnapshot) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::DarkGray))
        .title(Span::styled(" Event Log ", Style::default().fg(Color::Gray)));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.height == 0 {
        return;
    }

    let max_lines = inner.height as usize;
    let start = snap.event_log.len().saturating_sub(max_lines);
    let lines: Vec<Line> = snap.event_log[start..]
        .iter()
        .map(|s| Line::from(Span::styled(s.clone(), Style::default().fg(Color::Gray))))
        .collect();
    frame.render_widget(Paragraph::new(lines), inner);
}

fn format_runtime(secs: u64) -> String {
    let (h, m, s) = (secs / 3600, (secs / 60) % 60, secs % 60);
    format!("{h:02}:{m:02}:{s:02}")
}

fn render_footer(frame: &mut Frame, full: Rect, snap: &UiSnapshot, slim: bool) {
    // Bottom-right session stats: run time since launch, session QSOs (and how many of
    // them are on this band), total log QSOs.
    let band = crate::band::freq_to_band(snap.radio.dial_freq_hz).to_ascii_lowercase();
    let stats = if full.width >= 120 {
        format!(
            " Up {} | Session {} | {band} {} | Log {} ",
            format_runtime(snap.session_secs),
            snap.session_qsos,
            snap.session_band_qsos,
            snap.log_total
        )
    } else {
        // Compact form so the key hints still fit on narrow terminals; a phone has no
        // room for the run time as well.
        let up = match full.width >= 70 {
            true => format!("{} ", format_runtime(snap.session_secs)),
            false => String::new(),
        };
        format!("{up}S:{} {band}:{} L:{} ", snap.session_qsos, snap.session_band_qsos, snap.log_total)
    };
    let stats_w = (stats.chars().count() as u16).min(full.width / 2);
    let area = Rect { width: full.width - stats_w, ..full };
    let stats_area = Rect { x: full.x + full.width - stats_w, width: stats_w, ..full };
    frame.render_widget(
        Paragraph::new(stats).style(Style::default().fg(Color::Black).bg(Color::Cyan)),
        stats_area,
    );
    match &snap.modal {
        ModalState::Command { input } => {
            let line = Line::from(vec![
                Span::styled(
                    ": ",
                    Style::default()
                        .fg(Color::Yellow)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(input.clone(), Style::default().fg(Color::White)),
                Span::styled(
                    "_",
                    Style::default()
                        .fg(Color::Yellow)
                        .add_modifier(Modifier::BOLD),
                ),
            ]);
            frame.render_widget(
                Paragraph::new(line).style(Style::default().bg(Color::Blue)),
                area,
            );
        }
        _ if slim => {
            let k = |s: &'static str, c: Color| Span::styled(s, Style::default().fg(c).add_modifier(Modifier::BOLD));
            let hints = Line::from(vec![
                k("A", Color::Green),
                Span::raw(":Arm "),
                k("T", Color::Yellow),
                Span::raw(":Tx "),
                k("H", Color::Red),
                Span::raw(":Halt "),
                k("L", Color::Cyan),
                Span::raw(":Log "),
                k("F", Color::Cyan),
                Span::raw(":Hlp "),
                k("?/i", Color::Cyan),
                Span::raw(":Help"),
            ]);
            frame.render_widget(
                Paragraph::new(hints).style(Style::default().fg(Color::Gray)),
                area,
            );
        }
        _ => {
            let hints = Line::from(vec![
                Span::styled(" Tab", Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)),
                Span::raw(":Pane "),
                Span::styled("F", Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)),
                Span::raw(":Helpers "),
                Span::styled("A", Style::default().fg(Color::Green).add_modifier(Modifier::BOLD)),
                Span::raw(":Arm "),
                Span::styled("T", Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)),
                Span::raw(":TxEn "),
                Span::styled("H", Style::default().fg(Color::Red).add_modifier(Modifier::BOLD)),
                Span::raw(":Halt "),
                Span::styled("C", Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)),
                Span::raw(":CQ "),
                Span::styled("L", Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)),
                Span::raw(":Log "),
                Span::styled("a", Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)),
                Span::raw(":Add "),
                Span::styled("S", Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)),
                Span::raw(":Skip "),
                Span::styled("M", Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)),
                Span::raw(":Mode "),
                Span::styled("O", Style::default().fg(Color::Magenta).add_modifier(Modifier::BOLD)),
                Span::raw(":Op "),
                Span::styled(":", Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)),
                Span::raw(":Cmd "),
                Span::styled("?/i", Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)),
                Span::raw(":Help "),
                Span::styled("Q", Style::default().fg(Color::Red).add_modifier(Modifier::BOLD)),
                Span::raw(":Quit"),
            ]);
            frame.render_widget(
                Paragraph::new(hints).style(Style::default().fg(Color::Gray)),
                area,
            );
        }
    }
}

fn centered_rect(max_w: u16, max_h: u16, area: Rect) -> Rect {
    let w = max_w.min(area.width.saturating_sub(2)).max(10);
    let h = max_h.min(area.height.saturating_sub(2)).max(6);
    let x = area.x + (area.width.saturating_sub(w)) / 2;
    let y = area.y + (area.height.saturating_sub(h)) / 2;
    Rect::new(x, y, w, h)
}

fn render_am_order_modal(frame: &mut Frame, area: Rect, current: &str, sel: usize) {
    let popup = centered_rect(44, AmOrder::ALL.len() as u16 + 3, area);
    frame.render_widget(Clear, popup);
    let style = Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Yellow))
        .title(Span::styled(" Answer who first? ", style));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    let mut lines: Vec<Line> = AmOrder::ALL
        .iter()
        .enumerate()
        .map(|(i, o)| {
            let marker = if i == sel { ">" } else { " " };
            let mark = if o.name() == current { "\u{25cf}" } else { " " };
            let row = if i == sel { style } else { Style::default().fg(Color::White) };
            let text = format!("{marker}{mark} {} {:<7} {}", i + 1, o.name(), o.describe());
            Line::from(Span::styled(text, row))
        })
        .collect();
    lines.push(Line::from(Span::styled(
        "Enter:Choose  1-5:Pick  Esc:Cancel",
        Style::default().fg(Color::Cyan),
    )));
    frame.render_widget(Paragraph::new(lines), inner);
}

fn render_sort_modal(
    frame: &mut Frame,
    area: Rect,
    current: QueueSort,
    then: Option<QueueSort>,
    sel: usize,
    then_col: bool,
) {
    let popup = centered_rect(44, QueueSort::ALL.len() as u16 + 4, area);
    frame.render_widget(Clear, popup);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Yellow))
        .title(Span::styled(
            " Queue Sort (= calling order) ",
            Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Min(0), Constraint::Length(1)])
        .split(inner);
    let (list_area, hint_area) = (rows[1], rows[2]);
    let column = |active: bool| {
        if active {
            Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Gray)
        }
    };
    let header = Line::from(vec![
        Span::raw(" "),
        Span::styled(format!(" First: {} ", current.label()), column(!then_col)),
        Span::raw("  "),
        Span::styled(format!(" Then: {} ", then.map_or("-", QueueSort::label)), column(then_col)),
    ]);
    frame.render_widget(Paragraph::new(header), rows[0]);

    let items: Vec<ListItem> = QueueSort::ALL
        .iter()
        .map(|s| {
            let (mark, color) = if *s == current {
                ("\u{25cf}", Color::Cyan)
            } else if Some(*s) == then {
                ("+", Color::Green)
            } else {
                (" ", Color::White)
            };
            ListItem::new(Line::from(vec![
                Span::styled(format!("{mark} {} {:<8}", s.key(), s.label()), Style::default().fg(color)),
                Span::styled(s.describe(), Style::default().fg(Color::Gray)),
            ]))
        })
        .collect();
    let list = List::new(items)
        .highlight_symbol("\u{25b6} ")
        .highlight_style(outline_style(true));
    let mut state = ListState::default();
    state.select(Some(sel));
    frame.render_stateful_widget(list, list_area, &mut state);
    frame.render_widget(
        Paragraph::new(" Tab first/then  key pick  x clear  Esc")
            .style(Style::default().fg(Color::DarkGray)),
        hint_area,
    );
}

fn render_add_call_modal(
    frame: &mut Frame,
    area: Rect,
    call: &str,
    note: &str,
    band: &str,
    mode: &str,
    field_idx: usize,
) {
    let popup = centered_rect(54, 11, area);
    frame.render_widget(Clear, popup);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Yellow))
        .title(Span::styled(
            " Add Call to Queue ",
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    let fields = [
        ("Callsign", call),
        ("Note    ", note),
        ("Band    ", band),
        ("Mode    ", mode),
    ];

    let mut lines: Vec<Line> = Vec::with_capacity(8);
    lines.push(Line::from(""));
    for (idx, (label, val)) in fields.iter().enumerate() {
        let active = idx == field_idx;
        let prefix = if active { " > " } else { "   " };
        let cursor = if active { "_" } else { "" };
        let label_style = if active {
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::Gray)
        };
        let val_style = if active {
            Style::default()
                .fg(Color::White)
                .bg(Color::DarkGray)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::White)
        };
        lines.push(Line::from(vec![
            Span::styled(format!("{prefix}{label}: "), label_style),
            Span::styled(format!(" {val}{cursor} "), val_style),
        ]));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "   [Enter] Add  [Tab] Next  [Esc] Cancel",
        Style::default().fg(Color::Cyan),
    )));

    frame.render_widget(Paragraph::new(lines), inner);
}

fn render_activate_modal(frame: &mut Frame, area: Rect, form: &ActivateForm) {
    if form.picking {
        render_activate_list(frame, area, form);
        return;
    }
    let rows = form.rows();
    let popup = centered_rect(50, rows.len() as u16 + 6, area);
    frame.render_widget(Clear, popup);
    let title = if form.running {
        " Activation details "
    } else if form.resume.is_some() {
        " Continue activation "
    } else {
        " Start activation "
    };
    let style = Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Yellow))
        .title(Span::styled(title, style));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    let mut lines: Vec<Line> = rows
        .iter()
        .enumerate()
        .map(|(i, (label, value))| {
            let active = i == form.field;
            let label_style = if active { style } else { Style::default().fg(Color::Gray) };
            let value_style = if form.locked(i) {
                Style::default().fg(Color::DarkGray)
            } else if active {
                Style::default().fg(Color::White).bg(Color::DarkGray).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::White)
            };
            let cursor = if active && i > 0 && !form.locked(i) { "_" } else { "" };
            Line::from(vec![
                Span::styled(format!("{}{label:<11}", if active { ">" } else { " " }), label_style),
                Span::styled(format!(" {value}{cursor} "), value_style),
            ])
        })
        .collect();
    let hint = if !form.error.is_empty() {
        Span::styled(form.error.clone(), Style::default().fg(Color::Red))
    } else if form.running {
        Span::styled("End it with :act off", Style::default().fg(Color::Gray))
    } else {
        Span::styled("Space changes Type", Style::default().fg(Color::Gray))
    };
    lines.push(Line::from(hint));
    let go = if form.running {
        "Save"
    } else if form.resume.is_some() {
        "Continue"
    } else {
        "Start"
    };
    lines.push(Line::from(Span::styled(
        format!("Enter:{go}  Tab/Up/Down:Field  Esc:Cancel"),
        Style::default().fg(Color::Cyan),
    )));
    frame.render_widget(Paragraph::new(lines).wrap(ratatui::widgets::Wrap { trim: false }), inner);
}

/// The first step of the form: a new activation, or one to carry on with.
fn render_activate_list(frame: &mut Frame, area: Rect, form: &ActivateForm) {
    let total = form.past.len() + 1;
    let popup = centered_rect(50, total.min(10) as u16 + 3, area);
    frame.render_widget(Clear, popup);
    let style = Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Yellow))
        .title(Span::styled(" Activation: new or continue ", style));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    // Keep the highlight in view when there are more than fit.
    let shown = inner.height.saturating_sub(1).max(1) as usize;
    let first = form.pick.saturating_sub(shown - 1);
    let mut lines: Vec<Line> = (first..total)
        .take(shown)
        .map(|i| {
            let text = if i == 0 { "New activation" } else { form.past[i - 1].label.as_str() };
            let active = i == form.pick;
            let marker = if active { "> " } else { "  " };
            let row = if active { style } else { Style::default().fg(Color::White) };
            Line::from(Span::styled(format!("{marker}{text}"), row))
        })
        .collect();
    lines.push(Line::from(Span::styled(
        "Enter:Choose  Up/Down:Move  Esc:Cancel",
        Style::default().fg(Color::Cyan),
    )));
    frame.render_widget(Paragraph::new(lines), inner);
}

fn render_help_modal(frame: &mut Frame, area: Rect) {
    let popup = centered_rect(76, 27, area);
    frame.render_widget(Clear, popup);

    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Cyan))
        .title(Span::styled(
            " F8nt Help — Keybindings & Commands (Enter: full manual, Esc: close) ",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    let help_lines = vec![
        Line::from(Span::styled(
            "Navigation & Global Controls",
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from("  Tab/Shift-Tab     Cycle pane  |  z collapse/open it  |  Z open all"),
        Line::from("  Up/Down or j/k    Move selection (g/G, Home/End: top/bottom)"),
        Line::from("  Enter             Call selected decode/CQ/queued entry, or pick TX slot"),
        Line::from("  A                 Toggle FT8 Call Queue Arm / Disarm"),
        Line::from("  T or Space / H    Toggle TX Enable  |  Halt TX + Disarm (Esc: Halt)"),
        Line::from("  C / O / S         Call CQ (Tx6)  |  Run (CQ loop)  |  Skip target"),
        Line::from("  a / d (or Del)    Add call modal    |  Drop QSO (or del queue item)"),
        Line::from("  s or 0-9 / :sort  Queue: sort window / pick sort (= calling order)"),
        Line::from("  x/X x2/m/t/b  Queue: remove | clear | max | unheard | 1 band"),
        Line::from("  h / [ ] / a       Recent CQs: hide logged | retention | queue +/-"),
        Line::from("  [ or K / ] or J   Move selected queue entry up / down"),
        Line::from("  M / E / f / n     FT8/FT4 | Even/Odd | Hold TX freq | Cycle TX turns"),
        Line::from("  < > r / - +       TX offset -/+50 Hz | clear TX freq | RF power -/+"),
        Line::from("  W / P / B         Answering machine | Pounce/Hunt | Heard Me map"),
        Line::from("  L / U             Logbook (r rename, n new) | km or miles"),
        Line::from("  : / ? / i / Q     Command bar  |  Help  |  Full manual  |  Quit"),
        Line::from(""),
        Line::from(Span::styled(
            "Command Bar (:) Reference",
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from("  :add CALL [--band B] [--mode M] [note]  Queue callsign"),
        Line::from("  :del CALL | :up/:down CALL | :clear [B/M]"),
        Line::from("  :lever DIR [WEIGHT] | :unlever DIR      CQ directive priority"),
        Line::from("  :freq <Hz|kHz|MHz> | :band 20m | :mode ft8|ft4"),
        Line::from("  :tx-freq HZ|auto | :rx-freq HZ | :tx-gain G | :power 0..100 | :clear-freq"),
        Line::from("  :silence-timeout S | :cq-ttl S | :arm | :disarm | :halt | :skip | :cq [DIR] | :save | :quit"),
    ];

    frame.render_widget(Paragraph::new(help_lines).wrap(Wrap { trim: false }), inner);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::{SlotClock, WATERFALL_BINS};
    use crate::qso::QsoStage;
    use crate::queue::{QueueEntry, QueueKey, RecentCq};
    use crate::radio::RadioState;
    use crate::view::DecodeRow;
    use ft8_queue_engine::Mode;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn sample_snapshot(modal: ModalState) -> UiSnapshot {
        let mut wf_row = vec![0u8; WATERFALL_BINS];
        wf_row[10] = 40;
        wf_row[25] = 130;
        wf_row[40] = 200;
        wf_row[55] = 250;

        UiSnapshot {
            my_call: "W1AW".to_string(),
            my_grid: "FN31".to_string(),
            digital_mode: Mode::Ft8,
            radio: RadioState {
                backend_name: "TCI".to_string(),
                connected: true,
                device_info: "SunSDR2DX".to_string(),
                dial_freq_hz: 14_074_000,
                rf_mode: "DIGU".to_string(),
                ptt: false,
                s_meter_dbm: Some(-88.0),
                tx_drive_pct: Some(50),
                tx_power_w: Some(25.0),
                tx_swr: Some(1.2),
                pa_temp_c: None,
                supply_volts: None,
                audio_sample_rate: 48_000,
                last_error: None,
            },
            clock: SlotClock::from_utc_secs(37.5, Mode::Ft8),
            rx_rms_db: -34.0,
            waterfall: vec![wf_row.clone(), wf_row],
            spectrum: vec![0u8; WATERFALL_BINS],
            dx_call: "K1ABC".to_string(),
            dx_grid: "FN42".to_string(),
            rst_sent: -8,
            rst_rcvd: Some(-11),
            stage: QsoStage::Calling,
            active_tx: TxSlot::Tx1,
            tx_messages: [
                "K1ABC W1AW FN31".to_string(),
                "K1ABC W1AW -08".to_string(),
                "K1ABC W1AW R-08".to_string(),
                "K1ABC W1AW RR73".to_string(),
                "K1ABC W1AW 73".to_string(),
                "CQ W1AW FN31".to_string(),
            ],
            tx_enabled: true,
            tx_even: false,
            tx_freq_hz: 1500.0,
            rx_freq_hz: 1200.0,
            recommended_tx_freq_hz: Some(1820.0),
            hold_tx_freq: true,
            run: false,
            run_status: String::new(),
            am_order: "recent",
            collapsed: Default::default(),
            auto_seq: true,
            tx_gain: 0.5,
            qso_step_attempts: 1,
            armed: true,
            hunt: false,
            active_queue_call: Some("K1ABC".to_string()),
            active_tx_turns: 1,
            tx_turn_limit: 3,
            silence_timeout_s: 90,
            single_band: false,
            queue_hidden: 0,
            queue_entries: vec![(
                QueueKey::new("20M", "FT8"),
                QueueEntry {
                    call: "K1ABC".to_string(),
                    note: "rare".to_string(),
                    attempts: 1,
                    last_snr: Some(-8),
                    grid: Some("FN31".to_string()),
                    last_heard_unix: None,
                },
            )],
            logged_banner: None,
            logbook: None,
            max_tx_watts: 35.0,
            max_swr: 2.0,
            max_pa_temp: 0.0,
            tx_lockout: None,
            idle_alert_s: None,
            safety_alert: None,
            session_secs: 3725,
            session_qsos: 4,
            session_band_qsos: 3,
            log_total: 128,
            queue_sort: crate::queue::QueueSort::Manual,
            queue_sort_then: None,
            queue_max_calls: 3,
            queue_expire_s: 1800,
            hide_logged: false,
            show_helpers: true,
            answering: vec![],
            am_sel: 0,
            am_enabled: true,
            heard: None,
            view_mode: crate::view::ViewMode::Auto,
            cq_ttl_s: 600,
            queue_wanted: Vec::new(),
            queue_dist_km: vec![Some(1234.0)],
            units: Default::default(),
            levers: vec![("DX".to_string(), 50), ("POTA".to_string(), 30)],
            recent_cqs: vec![RecentCq {
                call: "JA1XYZ".to_string(),
                grid: Some("PM95".to_string()),
                directive: Some("DX".to_string()),
                message: "CQ DX JA1XYZ PM95".to_string(),
                snr: -12,
                dt: 0.1,
                df: 1800.0,
                band: "20M".to_string(),
                mode: "FT8".to_string(),
                is_even: true,
                last_seen: Instant::now(),
                worked_today: false,
            }],
            decodes: vec![
                DecodeRow {
                    utc_hhmmss: "000030".to_string(),
                    snr_db: -8,
                    dt_s: 0.1,
                    freq_hz: 1200.0,
                    message: "CQ K1ABC FN42".to_string(),
                    kind: DecodeKind::QueuedMatch,
                    is_even: true,
                    call: Some("K1ABC".to_string()),
                    grid: Some("FN42".to_string()),
                },
                DecodeRow {
                    utc_hhmmss: "000030".to_string(),
                    snr_db: -12,
                    dt_s: 0.2,
                    freq_hz: 1800.0,
                    message: "CQ DX JA1XYZ PM95".to_string(),
                    kind: DecodeKind::Cq,
                    is_even: true,
                    call: Some("JA1XYZ".to_string()),
                    grid: Some("PM95".to_string()),
                },
            ],
            event_log: vec!["TCI connected to SunSDR2DX".to_string()],
            focused: Pane::BandActivity,
            decode_sel: 0,
            queue_sel: 0,
            cq_sel: 0,
            tx_sel: 0,
            modal,
            status_msg: None,
        }
    }

    fn buffer_text(terminal: &Terminal<TestBackend>) -> String {
        let buf = terminal.backend().buffer();
        let mut out = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                out.push_str(buf[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    }

    #[test]
    fn render_normal_view_at_120x32_and_80x24() {
        for (w, h) in [(120, 32), (80, 24)] {
            let backend = TestBackend::new(w, h);
            let mut terminal = Terminal::new(backend).unwrap();
            let snap = sample_snapshot(ModalState::None);
            terminal.draw(|f| render(f, &snap)).unwrap();
            let text = buffer_text(&terminal);
            assert!(text.contains("W1AW [FN31]"), "missing station call/grid");
            assert!(text.contains("14.074.000 MHz"), "missing dial freq");
            assert!(text.contains("TCI Connected"), "missing TCI connected badge");
            assert!(text.contains("[ARMED]"), "missing ARMED pill");
            assert!(text.contains("[TX EN]"), "missing TX EN pill");
            assert!(text.contains("CQ K1ABC FN42"), "missing band activity decode");
            assert!(text.contains("JA1XYZ"), "missing recent CQ");
            assert!(text.contains("K1ABC"), "missing queued call");
        }
    }

    #[test]
    fn render_command_modal() {
        let backend = TestBackend::new(100, 28);
        let mut terminal = Terminal::new(backend).unwrap();
        let snap = sample_snapshot(ModalState::Command {
            input: "lever DX 50".to_string(),
        });
        terminal.draw(|f| render(f, &snap)).unwrap();
        let text = buffer_text(&terminal);
        assert!(text.contains(": lever DX 50_"), "missing command prompt");
    }

    #[test]
    fn render_add_call_modal() {
        let backend = TestBackend::new(100, 28);
        let mut terminal = Terminal::new(backend).unwrap();
        let snap = sample_snapshot(ModalState::AddCall {
            call: "N2XYZ".to_string(),
            note: "pota".to_string(),
            band: "20M".to_string(),
            mode: "FT8".to_string(),
            field_idx: 0,
        });
        terminal.draw(|f| render(f, &snap)).unwrap();
        let text = buffer_text(&terminal);
        assert!(text.contains("Add Call to Queue"), "missing modal title");
        assert!(text.contains("N2XYZ_"), "missing active callsign field");
        assert!(text.contains("[Enter] Add"), "missing modal hint");
    }

    #[test]
    fn message_involves_matches_call_tokens_only() {
        assert!(message_involves("W5DUI K4HXM 73", "K4HXM"));
        assert!(message_involves("<KE2GIZ> W1AW/4SC RR73", "ke2giz"));
        assert!(!message_involves("CQ K4HXMX EM12", "K4HXM"));
    }

    #[test]
    fn footer_shows_runtime_and_qso_counts() {
        let backend = TestBackend::new(120, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        let snap = sample_snapshot(ModalState::None);
        terminal.draw(|f| render(f, &snap)).unwrap();
        let text = buffer_text(&terminal);
        assert!(text.contains("Up 01:02:05"), "missing run time");
        assert!(text.contains("Session 4"), "missing session count");
        assert!(text.contains("20m 3"), "missing band count");
        assert!(text.contains("Log 128"), "missing log total");
    }

    #[test]
    fn run_timeout_popup_shows_the_elapsed_time() {
        for (w, h) in [(120u16, 32u16), (48, 30)] {
            let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
            let mut snap = sample_snapshot(ModalState::Help);
            snap.idle_alert_s = Some(725);
            terminal.draw(|f| render(f, &snap)).unwrap();
            let text = buffer_text(&terminal);
            for want in ["RUN TIMED OUT", "TX DISABLED", "00:12:05", "resume transmitting", ":run-timeout 20"] {
                assert!(text.contains(want), "{want} missing at {w}x{h}");
            }
        }
    }

    #[test]
    fn safety_trip_popup_renders_over_everything() {
        use crate::view::SafetyAlert;
        for (w, h) in [(120u16, 32u16), (58, 40)] {
            let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
            let mut snap = sample_snapshot(ModalState::None);
            snap.tx_lockout = Some("SWR 3.10:1 exceeds limit 2.00:1".into());
            snap.safety_alert = Some(SafetyAlert {
                reason: "SWR 3.10:1 exceeds limit 2.00:1".into(),
                age_ms: 0,
            });
            terminal.draw(|f| render(f, &snap)).unwrap();
            let t = buffer_text(&terminal);
            assert!(t.contains("TX SAFETY TRIP"), "{w}x{h}: missing title");
            assert!(t.contains("SWR 3.10:1 exceeds limit"), "{w}x{h}: missing reason");
            assert!(t.contains("TRANSMISSION STOPPED"));
            assert!(t.contains("re-enable TX"), "{w}x{h}: missing re-enable hint");
            snap.safety_alert = None;
            terminal.draw(|f| render(f, &snap)).unwrap();
            assert!(!buffer_text(&terminal).contains("TX SAFETY TRIP"));
        }
    }

    #[test]
    fn slim_layout_for_narrow_terminals() {
        let draw = |w: u16, h: u16| {
            let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
            let snap = sample_snapshot(ModalState::None);
            terminal.draw(|f| render(f, &snap)).unwrap();
            buffer_text(&terminal)
        };
        let t = draw(58, 55);
        assert!(t.contains("Band Activity"), "band activity missing");
        assert!(t.contains("FT8 Call Queue"), "queue missing");
        assert!(t.contains("Recent CQs"), "recent CQs missing");
        assert!(t.contains("mm:ss"), "compact time column missing");
        assert!(!t.contains(" DT "), "DT column should be dropped");
        assert!(!t.contains("Waterfall"), "waterfall box should be reduced to a strip");
        assert!(t.contains("Tx1") && t.contains("Tx6"), "Active QSO block missing");
        assert!(t.contains("Event Log"), "event log on tall screens");
        assert!(t.contains(":Help") && t.contains(":Hlp"), "footer must stay with the helper key");
        assert!(t.contains("[AM]"), "AM pill must be visible in the slim top bar");
        assert!(t.contains('\u{25b6}') && t.contains('\u{25c0}'), "selection outline markers");
        assert!(!t.contains("PM95"), "grid should be dropped in slim Recent CQs");
        // Band Activity sits left of the stacked Queue / Recent CQs.
        let col_of = |needle: &str| {
            t.lines().find_map(|l| l.find(needle).map(|b| l[..b].chars().count()))
        };
        assert!(col_of("Band Activity") < col_of("FT8 Call Queue"));
        assert!(col_of("FT8 Call Queue") == col_of("Recent CQs"), "queue and CQs share the right column");
        let row_of = |needle: &str| t.lines().position(|l| l.contains(needle));
        assert!(row_of("FT8 Call Queue") < row_of("Recent CQs"), "queue stacked above CQs");
        let wide = {
            let mut t = Terminal::new(TestBackend::new(120, 40)).unwrap();
            let snap = sample_snapshot(ModalState::None);
            t.draw(|f| render(f, &snap)).unwrap();
            buffer_text(&t)
        };
        assert!(wide.contains("PM95"), "grid stays in the full layout");
        // Short phone screens still keep the QSO block and footer.
        let s = draw(58, 26);
        assert!(s.contains("Tx1") && s.contains(":Help"));
    }

    #[test]
    fn answering_machine_panel_shows_only_when_callers_wait() {
        use crate::view::AmRow;
        for (w, h) in [(120u16, 40u16), (58, 55)] {
            let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
            let mut snap = sample_snapshot(ModalState::None);
            terminal.draw(|f| render(f, &snap)).unwrap();
            assert!(!buffer_text(&terminal).contains("Answering Machine"), "{w}x{h}: hidden when empty");
            snap.answering = vec![AmRow {
                call: "N7CALL".into(),
                grid: "CN87".into(),
                snr: -11,
                count: 3,
                age_s: 42,
                tried: false,
                worked: true,
                kind: "Grid",
            }];
            terminal.draw(|f| render(f, &snap)).unwrap();
            let t = buffer_text(&terminal);
            assert!(t.contains("Answering Machine (1)") || t.contains("Answering Machine"), "{w}x{h}: panel missing");
            if w < 80 {
                // Slim: sits to the right of the Active QSO block, on the same rows.
                let line = t.lines().find(|l| l.contains("Answering Machine")).unwrap();
                assert!(line.contains("Active QSO"), "slim: answering machine shares the Active QSO row");
                let col = |l: &str, n: &str| l[..l.find(n).unwrap()].chars().count();
                assert!(col(line, "Active QSO") < col(line, "Answering Machine"));
            }
            assert!(t.contains("N7CALL") && t.contains("x3"), "{w}x{h}: entry missing");
            assert!(t.contains("FT8 Call Queue") && t.contains("Recent CQs"), "{w}x{h}: other panes kept");
        }
    }

    #[test]
    fn view_mode_forces_slim_or_full() {
        use crate::view::ViewMode;
        let draw = |w: u16, mode: ViewMode| {
            let mut terminal = Terminal::new(TestBackend::new(w, 40)).unwrap();
            let mut snap = sample_snapshot(ModalState::None);
            snap.view_mode = mode;
            terminal.draw(|f| render(f, &snap)).unwrap();
            buffer_text(&terminal)
        };
        // Forced slim on a wide terminal: compact footer.
        let t = draw(120, ViewMode::Slim);
        assert!(t.contains(":Hlp"), "slim footer expected");
        // Auto on a wide terminal stays full; forced full on a narrow one too.
        assert!(draw(120, ViewMode::Auto).contains("FT8 Call Queue"));
        assert!(draw(90, ViewMode::Full).contains("FT8 Call Queue"));
        assert_eq!(ViewMode::parse("phone"), Some(ViewMode::Slim));
        assert_eq!(ViewMode::Auto.next().next().next(), ViewMode::Auto);
    }

    #[test]
    fn helper_footers_toggle_but_main_footer_stays() {
        let draw = |show: bool| {
            let backend = TestBackend::new(140, 40);
            let mut terminal = Terminal::new(backend).unwrap();
            let mut snap = sample_snapshot(ModalState::None);
            snap.show_helpers = show;
            terminal.draw(|f| render(f, &snap)).unwrap();
            buffer_text(&terminal)
        };
        let on = draw(true);
        assert!(on.contains("g/G:Top/Bot"), "band activity footer missing");
        assert!(on.contains("x:Remove selected"), "queue footer missing");
        assert!(on.contains("\u{2192}:Add"), "recent CQs footer missing");
        let off = draw(false);
        assert!(!off.contains("g/G:Top/Bot"));
        assert!(!off.contains("x:Remove selected"));
        assert!(!off.contains("\u{2192}:Add"));
        for t in [&on, &off] {
            assert!(t.contains(":Helpers"), "main footer must show the toggle key");
            assert!(t.contains(":Quit"), "main footer must always be visible");
        }
    }

    #[test]
    fn logged_banner_and_flash_render() {
        use crate::view::LoggedBanner;
        let mk = |age_ms: u64, qrz: QrzStatus| {
            let mut snap = sample_snapshot(ModalState::None);
            snap.logged_banner = Some(LoggedBanner {
                call: "K1ABC".into(),
                grid: "FN31".into(),
                band: "20M".into(),
                mode: "FT8".into(),
                rst_sent: "-12".into(),
                rst_rcvd: "-08".into(),
                age_ms,
                qrz,
            });
            let mut terminal = Terminal::new(TestBackend::new(120, 30)).unwrap();
            terminal.draw(|f| render(f, &snap)).unwrap();
            let text = buffer_text(&terminal);
            let bg = terminal.backend().buffer()[(0, 0)].bg;
            (text, bg)
        };
        // During a flash pulse the whole screen is green, banner text visible.
        let (text, bg) = mk(100, QrzStatus::Pending);
        assert!(text.contains("QSO LOGGED") && text.contains("K1ABC") && text.contains("QRZ"), "{text}");
        assert_eq!(bg, Color::Green);
        // Between pulses the screen is normal but the banner remains.
        let (text, bg) = mk(300, QrzStatus::Ok);
        assert!(text.contains("QSO LOGGED"));
        assert_ne!(bg, Color::Green);
        // After the flash window only the banner is left.
        let (text, bg) = mk(5000, QrzStatus::Failed);
        assert!(text.contains("QSO LOGGED") && text.contains("fail"));
        assert_ne!(bg, Color::Green);
    }

    fn heard_snapshot(enabled: bool, spots: bool) -> UiSnapshot {
        let mut snap = sample_snapshot(ModalState::HeardMe { sel: 0 });
        let now = 1_700_000_000;
        let mk = |call: &str, grid: &str, band: &str, lat: f64, lon: f64, d: f64| crate::heardme::HeardSpot {
            region: crate::region::region_for(lat, lon),
            call: call.into(),
            grid: grid.into(),
            snr_db: -9,
            band: band.into(),
            mode: "FT8".into(),
            freq_hz: 14_074_000,
            time_unix: now - 30,
            lat,
            lon,
            dist_km: Some(d),
            bearing_deg: Some(45.0),
        };
        let spots = if spots {
            vec![
                mk("JA1XYZ", "PM95", "20M", 35.5, 139.5, 10900.0),
                mk("G4ABC", "IO91", "40M", 51.5, -1.0, 5300.0),
            ]
        } else {
            vec![]
        };
        snap.heard = Some(crate::view::HeardView {
            enabled,
            live: enabled,
            status: String::new(),
            summary: vec![crate::heardme::BandSummary {
                band: "20M".into(),
                reporters: 2,
                farthest_km: Some(10900.0),
            }],
            spots,
            total: 7,
            me: Some((42.5, -71.0)),
            now_unix: now,
        });
        snap
    }

    #[test]
    fn heard_me_screen_lists_and_maps() {
        for (w, h) in [(120u16, 36u16), (58, 40)] {
            let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
            let snap = heard_snapshot(true, true);
            terminal.draw(|f| render(f, &snap)).unwrap();
            let t = buffer_text(&terminal);
            assert!(t.contains("Heard Me"), "{w}: title");
            assert!(t.contains("LIVE"), "{w}: status");
            assert!(t.contains("JA1XYZ") && t.contains("G4ABC"), "{w}: list rows");
            assert!(t.contains("10900km"), "{w}: distance");
            assert!(t.contains("B:Close"), "{w}: footer");
            assert!(t.contains("Map"), "{w}: map pane");
            assert!(t.contains("ME"), "{w}: own marker");
            assert!(t.contains("20M"), "{w}: band summary");
        }
    }

    #[test]
    fn heard_me_screen_explains_when_off_or_empty() {
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
        let snap = heard_snapshot(false, false);
        terminal.draw(|f| render(f, &snap)).unwrap();
        let t = buffer_text(&terminal);
        assert!(t.contains("Heard Me is OFF") && t.contains("Privacy"));
        let snap = heard_snapshot(true, false);
        terminal.draw(|f| render(f, &snap)).unwrap();
        assert!(buffer_text(&terminal).contains("No reports yet"));
    }

    #[test]
    fn render_help_modal() {
        let backend = TestBackend::new(100, 28);
        let mut terminal = Terminal::new(backend).unwrap();
        let snap = sample_snapshot(ModalState::Help);
        terminal.draw(|f| render(f, &snap)).unwrap();
        let text = buffer_text(&terminal);
        assert!(text.contains("Keybindings & Commands"), "missing help title");
        assert!(text.contains(":lever DIR [WEIGHT]"), "missing lever command help");
        assert!(text.contains(":power 0..100"), "missing power command help");
    }

    #[test]
    fn render_live_tx_power_and_high_swr_feedback() {
        let backend = TestBackend::new(120, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut snap = sample_snapshot(ModalState::None);
        snap.radio.ptt = true;
        snap.radio.tx_drive_pct = Some(45);
        snap.radio.tx_power_w = Some(42.5);
        snap.radio.tx_swr = Some(2.85);
        terminal.draw(|f| render(f, &snap)).unwrap();
        let text = buffer_text(&terminal);
        assert!(text.contains("DRV:45%"), "missing drive percent");
        assert!(text.contains("OUT:42.5W"), "missing live TX output power");
        assert!(text.contains("SWR:2.85:1 HIGH SWR!"), "missing high SWR alert");
    }

    #[test]
    fn idle_rx_shows_drive_percent_instead_of_zero_watts() {
        let backend = TestBackend::new(120, 30);
        let mut terminal = Terminal::new(backend).unwrap();
        let mut snap = sample_snapshot(ModalState::None);
        snap.radio.ptt = false;
        snap.radio.tx_drive_pct = Some(45);
        snap.radio.tx_power_w = Some(0.0);
        terminal.draw(|f| render(f, &snap)).unwrap();
        let text = buffer_text(&terminal);
        assert!(text.contains("OUT:45%"), "missing idle drive percent");
        assert!(!text.contains("0.0W"), "still shows 0.0W");
        assert!(!text.contains("DRV:45%"), "duplicate drive pill");
    }

    #[test]
    fn sort_window_lists_every_option() {
        let backend = TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).unwrap();
        let snap = sample_snapshot(ModalState::Sort { sel: 8, then_col: false });
        terminal.draw(|f| render(f, &snap)).unwrap();
        let text = buffer_text(&terminal);
        assert!(text.contains("Queue Sort"), "missing title");
        for s in QueueSort::ALL {
            assert!(text.contains(s.describe()), "missing {}", s.label());
        }
    }

    #[test]
    fn queue_and_heard_panes_show_state_or_country() {
        let dir = tempfile::TempDir::new().unwrap();
        let state = dir.path().join("s.json");
        let adif = dir.path().join("l.adi");
        let app = crate::app::App::new(<crate::config::Config as clap::Parser>::parse_from([
            "f8nt", "--radio", "sim", "--call", "N0CALL", "--grid", "FN31",
            "--state-file", state.to_str().unwrap(), "--adif", adif.to_str().unwrap(),
        ]));
        let mut snap = app.snapshot();
        let cq = |call: &str, grid: Option<&str>| crate::queue::RecentCq {
            call: call.into(),
            grid: grid.map(Into::into),
            directive: None,
            message: String::new(),
            snr: -10,
            dt: 0.0,
            df: 1500.0,
            band: "20M".into(),
            mode: "FT8".into(),
            is_even: true,
            last_seen: Instant::now(),
            worked_today: false,
        };
        snap.recent_cqs = vec![crate::queue::RecentCq { directive: Some("POTA".into()), ..cq("W5ABC", Some("EM12")) }, cq("JA1XYZ", Some("PM95")), cq("K9ZZZ", None)];
        snap.queue_entries = vec![(
            crate::queue::QueueKey::new("ANY", "ANY"),
            crate::queue::QueueEntry {
                call: "DL1QQ".into(),
                note: String::new(),
                attempts: 0,
                last_snr: None,
                grid: Some("JO62".into()),
                last_heard_unix: None,
            },
        )];
        for (w, h, view) in [(160, 40, crate::view::ViewMode::Full), (60, 40, crate::view::ViewMode::Slim)] {
            snap.view_mode = view;
            let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, h)).unwrap();
            t.draw(|f| render(f, &snap)).unwrap();
            let screen: String = t.backend().buffer().content.iter().map(|c| c.symbol()).collect();
            let directive = if w < 80 { "W5ABC    TX  POT " } else { "W5ABC    TX  POTA" };
            for want in [directive, "JA1XYZ   JPN", "DL1QQ  DEU"] {
                assert!(screen.contains(want), "{want} missing at width {w}");
            }
        }
    }

    #[test]
    fn logbook_screen_renders_logs_and_qsos() {
        let mut snap = sample_snapshot(ModalState::Logbook {
            log_sel: 1,
            qso_sel: 0,
            on_logs: true,
            prompt: Some(crate::view::LogPrompt { new_log: false, input: "2026-12-24-f8nt".into() }),
        });
        let log = |name: &str, rotated: Option<&str>, missing| crate::logbook::LogInfo {
            path: format!("/logs/{name}.adi").into(),
            name: name.into(),
            created: "2026-12-24".into(),
            rotated: rotated.map(String::from),
            qsos: 1,
            missing,
        };
        snap.logbook = Some(std::sync::Arc::new(crate::view::LogbookView {
            logs: vec![log("f8nt", None, false), log("old-log", Some("2026-12-25"), true)],
            qsos: vec![crate::logbook::QsoRow {
                date: "20261224".into(),
                time: "172000".into(),
                call: "K9XYZ".into(),
                grid: "EN70".into(),
                ..Default::default()
            }],
            ..Default::default()
        }));
        for (w, h) in [(100, 30), (48, 30), (20, 10)] {
            let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
            term.draw(|f| render(f, &snap)).unwrap();
            if w < 48 {
                continue;
            }
            let text: String = term.backend().buffer().content().iter().map(|c| c.symbol()).collect();
            for want in ["MISSING", "K9XYZ", "2026-12-24 1720", "Last known location", "Rename to"] {
                assert!(text.contains(want), "{w}x{h}: {want}");
            }
        }
    }


    #[test]
    fn footer_shows_the_logbook_key_at_every_size() {
        for (w, h) in [(48, 30), (80, 24), (160, 40)] {
            let mut snap = sample_snapshot(ModalState::None);
            snap.log_total = 12345;
            let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
            term.draw(|f| render(f, &snap)).unwrap();
            let cells = term.backend().buffer().content();
            let footer: String = cells[cells.len() - w as usize..].iter().map(|c| c.symbol()).collect();
            assert!(footer.contains("L:Log"), "{w}x{h}: {footer}");
        }
    }


    #[test]
    fn slim_heard_tags_drop_their_brackets() {
        let mut snap = sample_snapshot(ModalState::None);
        snap.recent_cqs = vec![crate::queue::RecentCq {
            call: "K1ABC".into(),
            grid: Some("FN31".into()),
            directive: None,
            message: String::new(),
            snr: -10,
            dt: 0.0,
            df: 1500.0,
            band: "20M".into(),
            mode: "FT8".into(),
            is_even: true,
            last_seen: Instant::now(),
            worked_today: true,
        }];
        // K1ABC is also in the sample queue.
        for (view, want) in [(crate::view::ViewMode::Slim, "0s Q B4"), (crate::view::ViewMode::Full, "0s [Q] [B4]")] {
            snap.view_mode = view;
            let mut term = Terminal::new(TestBackend::new(160, 40)).unwrap();
            term.draw(|f| render(f, &snap)).unwrap();
            let text: String = term.backend().buffer().content().iter().map(|c| c.symbol()).collect();
            assert!(text.contains(want), "{want}");
        }
    }

}
