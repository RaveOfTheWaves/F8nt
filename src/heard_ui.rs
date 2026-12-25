//! Full-screen "Heard Me" view: who is receiving my signal, as a list and on a world map.

use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::symbols::Marker;
use ratatui::text::{Line, Span};
use ratatui::widgets::canvas::{Canvas, Line as MapLine, Map, MapResolution, Points};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::Frame;

use crate::heardme::{HeardSpot, SUMMARY_WINDOW_S};
use crate::ui::{outline_style, SLIM_WIDTH};
use crate::config::Units;
use crate::view::{HeardView, UiSnapshot};

/// Map color per band so propagation patterns are visible at a glance.
pub fn band_color(band: &str) -> Color {
    match band.to_ascii_uppercase().as_str() {
        "160M" => Color::Red,
        "80M" => Color::LightRed,
        "60M" => Color::Magenta,
        "40M" => Color::LightMagenta,
        "30M" => Color::Yellow,
        "20M" => Color::LightYellow,
        "17M" => Color::Green,
        "15M" => Color::LightGreen,
        "12M" => Color::Cyan,
        "10M" => Color::LightCyan,
        "6M" => Color::LightBlue,
        _ => Color::White,
    }
}

fn fmt_age(secs: i64) -> String {
    let s = secs.max(0);
    match s {
        0..=59 => format!("{s}s"),
        60..=3599 => format!("{}m", s / 60),
        _ => format!("{}h", s / 3600),
    }
}

pub fn render_heard_screen(frame: &mut Frame, area: Rect, snap: &UiSnapshot, sel: usize) {
    frame.render_widget(Clear, area);
    let Some(h) = snap.heard.as_ref() else { return };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Cyan))
        .title(Span::styled(
            format!(" Heard Me: who is hearing {} (B/Esc close) ", snap.my_call),
            Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.height < 6 || inner.width < 20 {
        return;
    }
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(2), Constraint::Min(3), Constraint::Length(1)])
        .split(inner);
    render_header(frame, rows[0], h, snap.units);
    render_footer(frame, rows[2]);

    if !h.enabled {
        let msg = vec![
            Line::from(Span::styled("Heard Me is OFF", Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD))),
            Line::from(""),
            Line::from("Press o (or run :heard on) to start. F8nt then subscribes to the public"),
            Line::from("PSK Reporter MQTT feed and lists every station reporting your signal."),
            Line::from(""),
            Line::from(Span::styled(
                "Privacy: your callsign is sent to mqtt.pskreporter.info (plain TCP).",
                Style::default().fg(Color::Gray),
            )),
            Line::from(Span::styled(":save keeps the setting; off by default.", Style::default().fg(Color::Gray))),
        ];
        frame.render_widget(Paragraph::new(msg).wrap(Wrap { trim: true }), rows[1]);
        return;
    }

    let wide = inner.width >= SLIM_WIDTH + 20;
    let body = if wide {
        Layout::default()
            .direction(Direction::Horizontal)
            // Wide enough for every list column where possible; the map takes the rest.
            .constraints([Constraint::Length(62.min(inner.width * 3 / 5)), Constraint::Min(20)])
            .split(rows[1])
    } else {
        Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Percentage(45), Constraint::Percentage(55)])
            .split(rows[1])
    };
    let (map_area, list_area) = if wide { (body[1], body[0]) } else { (body[0], body[1]) };
    let sel = sel.min(h.spots.len().saturating_sub(1));
    render_list(frame, list_area, h, sel, inner.width < SLIM_WIDTH, snap.units);
    render_map(frame, map_area, h, sel);
}

fn render_header(frame: &mut Frame, area: Rect, h: &HeardView, units: Units) {
    let (dot, color, text) = if !h.enabled {
        ("o", Color::DarkGray, "OFF".to_string())
    } else if h.live {
        ("*", Color::Green, "LIVE".to_string())
    } else {
        ("o", Color::Yellow, if h.status.is_empty() { "connecting".into() } else { h.status.clone() })
    };
    let l1 = Line::from(vec![
        Span::styled(format!("{dot} {text}"), Style::default().fg(color).add_modifier(Modifier::BOLD)),
        Span::styled(
            format!("   {} stations on the map, {} reports this session", h.spots.len(), h.total),
            Style::default().fg(Color::Gray),
        ),
    ]);
    let mut spans = vec![Span::styled(format!("last {}m: ", SUMMARY_WINDOW_S / 60), Style::default().fg(Color::Gray))];
    if h.summary.is_empty() {
        spans.push(Span::styled("nobody yet (transmit and wait for reports)", Style::default().fg(Color::DarkGray)));
    }
    for b in h.summary.iter().take(6) {
        spans.push(Span::styled(
            format!("{} ", b.band),
            Style::default().fg(band_color(&b.band)).add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::raw(match b.farthest_km {
            Some(d) => format!("{} rx/{}  ", b.reporters, units.distance(d)),
            None => format!("{} rx  ", b.reporters),
        }));
    }
    frame.render_widget(Paragraph::new(vec![l1, Line::from(spans)]), area);
}

fn render_footer(frame: &mut Frame, area: Rect) {
    let narrow = area.width < 60;
    let mut spans = Vec::new();
    for (k, long, short) in [
        ("j/k", "Select", "Sel"),
        ("g/G", "Top/Bot", "Ends"),
        ("c", "Clear", "Clr"),
        ("o", "On/Off", "On"),
        ("U", "km/mi", "km/mi"),
        ("B", "Close", "Close"),
    ] {
        spans.push(Span::styled(k, Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)));
        spans.push(Span::raw(if narrow { format!(":{short} ") } else { format!(":{long}  ") }));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)).style(Style::default().fg(Color::Gray)), area);
}

fn spot_line(s: &HeardSpot, now: i64, slim: bool, units: Units) -> Line<'static> {
    let dist = match s.dist_km {
        Some(d) => format!("{:>7}", units.distance(d)),
        None => format!("{:>7}", format!("--{}", units.suffix())),
    };
    let brg = s.bearing_deg.map(|b| format!("{b:>3.0}\u{b0}")).unwrap_or_else(|| " --\u{b0}".into());
    let mut spans = vec![
        Span::styled(format!("{:<9}", s.call), Style::default().add_modifier(Modifier::BOLD)),
    ];
    // US state or DX country.
    spans.push(Span::styled(
        format!(" {:<10.10}", s.region.unwrap_or("?")),
        Style::default().fg(Color::Magenta),
    ));
    if !slim {
        spans.push(Span::styled(format!(" {:<6}", s.grid), Style::default().fg(Color::Gray)));
    }
    spans.push(Span::styled(format!(" {:+3}", s.snr_db), Style::default().fg(Color::White)));
    spans.push(Span::styled(format!(" {:<4}", s.band), Style::default().fg(band_color(&s.band))));
    if !slim {
        spans.push(Span::styled(format!(" {:<3}", s.mode), Style::default().fg(Color::Yellow)));
    }
    spans.push(Span::styled(format!(" {dist}"), Style::default().fg(Color::Cyan)));
    spans.push(Span::styled(format!(" {brg}"), Style::default().fg(Color::Gray)));
    spans.push(Span::styled(format!(" {:>4}", fmt_age(now - s.time_unix)), Style::default().fg(Color::Gray)));
    Line::from(spans)
}

fn render_list(frame: &mut Frame, area: Rect, h: &HeardView, sel: usize, slim: bool, units: Units) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Cyan))
        .title(format!(" Heard me ({}) ", h.spots.len()));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if h.spots.is_empty() {
        frame.render_widget(
            Paragraph::new("No reports yet. Transmit and keep this open;\nreports arrive within a minute or two.")
                .style(Style::default().fg(Color::DarkGray))
                .wrap(Wrap { trim: true }),
            inner,
        );
        return;
    }
    let items: Vec<ListItem> = h.spots.iter().map(|s| ListItem::new(spot_line(s, h.now_unix, slim, units))).collect();
    let list = List::new(items).highlight_style(outline_style(true)).highlight_symbol("\u{25b6} ");
    let mut state = ListState::default();
    state.select(Some(sel));
    frame.render_stateful_widget(list, inner, &mut state);
}

fn render_map(frame: &mut Frame, area: Rect, h: &HeardView, sel: usize) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Cyan))
        .title(" Map ");

    // Group points by band so each band keeps its own color.
    let mut groups: Vec<(Color, Vec<(f64, f64)>)> = Vec::new();
    for s in &h.spots {
        let c = band_color(&s.band);
        match groups.iter_mut().find(|g| g.0 == c) {
            Some(g) => g.1.push((s.lon, s.lat)),
            None => groups.push((c, vec![(s.lon, s.lat)])),
        }
    }
    let selected = h.spots.get(sel).cloned();
    let me = h.me;

    let canvas = Canvas::default()
        .block(block)
        .marker(Marker::Braille)
        .x_bounds([-180.0, 180.0])
        .y_bounds([-60.0, 85.0])
        .paint(move |ctx| {
            ctx.draw(&Map { color: Color::DarkGray, resolution: MapResolution::High });
            ctx.layer();
            for (color, pts) in &groups {
                ctx.draw(&Points { coords: pts, color: *color });
            }
            // A visible dot per station (braille points alone are easy to miss).
            for (color, pts) in &groups {
                for (x, y) in pts {
                    ctx.print(*x, *y, Line::from(Span::styled("\u{25cf}", Style::default().fg(*color))));
                }
            }
            if let (Some(m), Some(s)) = (me, &selected) {
                for (x1, y1, x2, y2) in path_segments((m.1, m.0), (s.lon, s.lat)) {
                    ctx.draw(&MapLine { x1, y1, x2, y2, color: Color::White });
                }
            }
            if let Some(s) = &selected {
                ctx.print(
                    s.lon,
                    s.lat,
                    Line::from(Span::styled(
                        format!("\u{25c9} {}", s.call),
                        Style::default().fg(Color::White).add_modifier(Modifier::BOLD),
                    )),
                );
            }
            if let Some(m) = me {
                ctx.print(
                    m.1,
                    m.0,
                    Line::from(Span::styled(
                        "\u{2605} ME",
                        Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
                    )),
                );
            }
        });
    frame.render_widget(canvas, area);
}

/// Line segments from `a` to `b` (lon, lat) on a flat world map. A path that would cross the
/// antimeridian is split in two so it goes the short way around instead of across the map.
pub fn path_segments(a: (f64, f64), b: (f64, f64)) -> Vec<(f64, f64, f64, f64)> {
    if (a.0 - b.0).abs() <= 180.0 {
        return vec![(a.0, a.1, b.0, b.1)];
    }
    // Shift the western point east by 360 and interpolate latitude at the +180 edge.
    let (w, e) = if a.0 < b.0 { (a, b) } else { (b, a) };
    let w_shift = (w.0 + 360.0, w.1);
    let t = (180.0 - e.0) / (w_shift.0 - e.0);
    let lat_edge = e.1 + t * (w_shift.1 - e.1);
    vec![(e.0, e.1, 180.0, lat_edge), (-180.0, lat_edge, w.0, w.1)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_paths_are_one_segment_and_long_ones_wrap() {
        assert_eq!(path_segments((-71.0, 42.0), (-1.0, 51.0)).len(), 1);
        // New England to Japan goes west across the Pacific: two segments meeting at +/-180.
        let segs = path_segments((-71.0, 42.5), (139.5, 35.5));
        assert_eq!(segs.len(), 2);
        assert_eq!(segs[0].2, 180.0);
        assert_eq!(segs[1].0, -180.0);
        assert!((segs[0].3 - segs[1].1).abs() < 1e-9);
    }
}
