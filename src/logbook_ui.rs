//! Logbook screen: the list of log files and the QSOs in the selected one.

use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::Frame;

use crate::view::{LogPrompt, LogbookView};

fn block(title: String, focused: bool) -> Block<'static> {
    let color = if focused { Color::Yellow } else { Color::Cyan };
    Block::default().borders(Borders::ALL).border_style(Style::default().fg(color)).title(title)
}

fn list(frame: &mut Frame, area: Rect, title: String, items: Vec<ListItem>, sel: usize, focused: bool) {
    let b = block(title, focused);
    let inner = b.inner(area);
    frame.render_widget(b, area);
    let mut state = ListState::default();
    state.select((!items.is_empty()).then_some(sel));
    frame.render_stateful_widget(
        List::new(items)
            .highlight_symbol("\u{25b6} ")
            .highlight_style(crate::ui::outline_style(focused)),
        inner,
        &mut state,
    );
}

fn fmt_date(d: &str) -> String {
    match (d.get(0..4), d.get(4..6), d.get(6..8)) {
        (Some(y), Some(m), Some(day)) => format!("{y}-{m}-{day}"),
        _ => d.to_string(),
    }
}

pub fn render(
    frame: &mut Frame,
    area: Rect,
    view: &LogbookView,
    log_sel: usize,
    qso_sel: usize,
    on_logs: bool,
    prompt: Option<&LogPrompt>,
) {
    frame.render_widget(Clear, area);
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length((view.logs.len() as u16 + 2).clamp(3, (area.height / 3).max(3))),
            Constraint::Length(2),
            Constraint::Min(3),
            Constraint::Length(2),
        ])
        .split(area);
    let wide = area.width >= 70;

    let logs = view
        .logs
        .iter()
        .map(|l| {
            let (tag, color) = match (&l.rotated, l.missing) {
                (None, _) => ("active".to_string(), Color::Green),
                (Some(_), true) => ("MISSING".to_string(), Color::Red),
                (Some(r), false) => (if wide { format!("closed {r}") } else { "closed".into() }, Color::Gray),
            };
            ListItem::new(Line::from(vec![
                Span::styled(format!("{:<24} ", l.name), Style::default().add_modifier(Modifier::BOLD)),
                Span::raw(format!("{:>5} QSOs  ", l.qsos)),
                Span::styled(tag, Style::default().fg(color)),
            ]))
        })
        .collect();
    list(frame, rows[0], " Logbooks ".into(), logs, log_sel, on_logs);

    let location = view.logs.get(log_sel).map(|l| {
        let what = if l.missing { "Not found. Last known location" } else { "Location" };
        format!("{what}: {}", l.path.display())
    });
    let mut info = location.unwrap_or_default();
    if let Some(e) = &view.error {
        info = e.clone();
    }
    frame.render_widget(
        Paragraph::new(info).style(Style::default().fg(Color::Gray)).wrap(Wrap { trim: false }),
        rows[1],
    );

    let qsos = view
        .qsos
        .iter()
        .map(|q| {
            let time = q.time.get(0..4).unwrap_or(&q.time);
            let mut s = format!(
                "{} {time:<4} {:<8} {:<4} {:<3} {:>3}/{:<3}",
                fmt_date(&q.date),
                q.call,
                q.band,
                q.mode,
                q.sent,
                q.rcvd
            );
            if wide {
                let region = crate::region::region_for_grid(&q.grid).unwrap_or("");
                s.push_str(&format!(" {:<6} {region}", q.grid));
            }
            ListItem::new(s)
        })
        .collect();
    let title = format!(" QSOs ({}), newest first · sent/rcvd ", view.qsos.len());
    list(frame, rows[2], title, qsos, qso_sel, !on_logs);

    let footer = match prompt {
        Some(p) => {
            let what = if p.new_log { "New log name" } else { "Rename to" };
            vec![
                Line::from(vec![
                    Span::styled(format!("{what}: "), Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD)),
                    Span::raw(format!("{}_", p.input)),
                ]),
                Line::from("Enter: confirm   Esc: cancel   Ctrl-U: clear"),
            ]
        }
        None => vec![
            Line::from(view.message.clone().unwrap_or_default()),
            Line::from("Tab: list  j/k g/G: move  r: rename  n: new log  L/Esc: close"),
        ],
    };
    frame.render_widget(Paragraph::new(footer), rows[3]);
}
