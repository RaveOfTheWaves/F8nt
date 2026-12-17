//! Interactive first-run Quick Start TUI wizard (`--setup` or automatic when no config exists).

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};
use ratatui::{Frame, Terminal};

use crate::band::BANDS;
use crate::config::{DigitalModeArg, RadioKind};
use crate::settings::UserSettings;

const SAMPLE_RATES: &[u32] = &[48_000, 24_000, 12_000];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WizardStep {
    Station = 0,
    Radio = 1,
    PowerAndMode = 2,
    Review = 3,
}

impl WizardStep {
    pub fn next(self) -> Self {
        match self {
            Self::Station => Self::Radio,
            Self::Radio => Self::PowerAndMode,
            Self::PowerAndMode => Self::Review,
            Self::Review => Self::Review,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Self::Station => Self::Station,
            Self::Radio => Self::Station,
            Self::PowerAndMode => Self::Radio,
            Self::Review => Self::PowerAndMode,
        }
    }

    pub fn number(self) -> usize {
        self as usize + 1
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WizardOutcome {
    Continue,
    SaveAndLaunch,
    Cancelled,
}

#[derive(Debug, Clone)]
pub struct QuickStartState {
    pub step: WizardStep,
    pub field: usize,
    pub config_path: PathBuf,
    pub error: Option<String>,

    // Step 1: Station
    pub call: String,
    pub grid: String,

    // Step 2: Radio
    pub radio: RadioKind,
    pub tci_url: String,
    pub tci_trx: String,
    pub tci_sample_rate_idx: usize,
    pub flex_host: String,
    pub flex_slice: String,
    pub flex_dax_ch: String,
    pub rigctld: String,
    pub audio_in: String,
    pub audio_out: String,
    pub vox_lead_str: String,

    // Step 3: Power & Operating defaults
    pub power_pct: u8,
    pub tx_gain_str: String,
    pub mode: DigitalModeArg,
    pub band_idx: usize,
    pub arm: bool,

    // Preserved fields
    base: UserSettings,
}

impl QuickStartState {
    pub fn from_settings(settings: UserSettings, config_path: PathBuf) -> Self {
        let sr_idx = SAMPLE_RATES
            .iter()
            .position(|&r| r == settings.tci_sample_rate)
            .unwrap_or(0);
        let band_name = settings.band.as_deref().unwrap_or("20M");
        let band_idx = BANDS
            .iter()
            .position(|b| b.name.eq_ignore_ascii_case(band_name))
            .unwrap_or(5); // 20M
        let call = if settings.call.eq_ignore_ascii_case("N0CALL") {
            String::new()
        } else {
            settings.call.clone()
        };
        let grid = if settings.grid.eq_ignore_ascii_case("EM00") && call.is_empty() {
            String::new()
        } else {
            settings.grid.clone()
        };

        Self {
            step: WizardStep::Station,
            field: 0,
            config_path,
            error: None,
            call,
            grid,
            radio: settings.radio,
            tci_url: settings.tci_url.clone(),
            tci_trx: settings.tci_trx.to_string(),
            tci_sample_rate_idx: sr_idx,
            flex_host: settings.flex_host.clone(),
            flex_slice: settings.flex_slice.to_string(),
            flex_dax_ch: settings.flex_dax_ch.to_string(),
            rigctld: settings.rigctld.clone(),
            audio_in: settings.audio_in.clone().unwrap_or_default(),
            audio_out: settings.audio_out.clone().unwrap_or_default(),
            vox_lead_str: settings.vox_lead_ms.to_string(),
            power_pct: settings.power.unwrap_or(25).min(100),
            tx_gain_str: format!("{:.2}", settings.tx_gain),
            mode: settings.mode,
            band_idx,
            arm: settings.arm,
            base: settings,
        }
    }

    pub fn field_count(&self) -> usize {
        match self.step {
            WizardStep::Station => 2, // call, grid
            WizardStep::Radio => match self.radio {
                RadioKind::Tci => 4,    // backend, url, trx, sample_rate
                RadioKind::Flex => 4,   // backend, host, slice, dax_ch
                RadioKind::Hamlib => 4, // backend, rigctld, audio_in, audio_out
                RadioKind::Audio => 4,  // backend, audio_in, audio_out, vox_lead_ms
                RadioKind::Sim => 1,    // backend only
            },
            WizardStep::PowerAndMode => 5, // power, tx_gain, mode, band, arm
            WizardStep::Review => 0,
        }
    }

    pub fn build_settings(&self) -> UserSettings {
        let mut s = self.base.clone();
        let call = self.call.trim().to_ascii_uppercase();
        s.call = if call.is_empty() {
            "N0CALL".to_string()
        } else {
            call
        };
        let grid: String = self
            .grid
            .trim()
            .to_ascii_uppercase()
            .chars()
            .take(4)
            .collect();
        s.grid = if grid.is_empty() {
            "EM00".to_string()
        } else {
            grid
        };
        s.radio = self.radio;
        s.tci_url = if self.tci_url.trim().is_empty() {
            "ws://127.0.0.1:50001".to_string()
        } else {
            self.tci_url.trim().to_string()
        };
        s.tci_trx = self.tci_trx.trim().parse::<u32>().unwrap_or(0);
        s.tci_sample_rate = SAMPLE_RATES[self.tci_sample_rate_idx];
        s.flex_host = if self.flex_host.trim().is_empty() {
            "auto".to_string()
        } else {
            self.flex_host.trim().to_string()
        };
        s.flex_slice = self.flex_slice.trim().parse::<u32>().unwrap_or(0);
        s.flex_dax_ch = self.flex_dax_ch.trim().parse::<u8>().unwrap_or(1).clamp(1, 8);
        s.rigctld = if self.rigctld.trim().is_empty() {
            "127.0.0.1:4532".to_string()
        } else {
            self.rigctld.trim().to_string()
        };
        s.audio_in = {
            let v = self.audio_in.trim();
            if v.is_empty() { None } else { Some(v.to_string()) }
        };
        s.audio_out = {
            let v = self.audio_out.trim();
            if v.is_empty() { None } else { Some(v.to_string()) }
        };
        s.vox_lead_ms = self.vox_lead_str.trim().parse::<u16>().unwrap_or(100).min(1000);
        s.power = Some(self.power_pct.min(100));
        s.tx_gain = self
            .tx_gain_str
            .trim()
            .parse::<f32>()
            .unwrap_or(0.5)
            .clamp(0.05, 1.0);
        s.mode = self.mode;
        s.band = Some(BANDS[self.band_idx].name.to_string());
        s.arm = self.arm;
        s
    }

    fn validate_current_step(&mut self) -> bool {
        self.error = None;
        match self.step {
            WizardStep::Station => {
                let c = self.call.trim();
                if c.len() < 3 {
                    self.error = Some("Enter your station callsign (at least 3 chars, e.g. W1AW)".into());
                    return false;
                }
                let g = self.grid.trim();
                if g.len() < 4 {
                    self.error = Some("Enter your 4-character grid square (e.g. FN31)".into());
                    return false;
                }
                true
            }
            WizardStep::Radio => match self.radio {
                RadioKind::Tci => {
                    if !self.tci_url.trim().starts_with("ws://")
                        && !self.tci_url.trim().starts_with("wss://")
                    {
                        self.error = Some("TCI URL should start with ws:// or wss://".into());
                        return false;
                    }
                    true
                }
                RadioKind::Flex => true,
                RadioKind::Hamlib => {
                    if !self.rigctld.trim().contains(':') {
                        self.error = Some("rigctld address should be host:port (e.g. 127.0.0.1:4532)".into());
                        return false;
                    }
                    true
                }
                RadioKind::Audio => {
                    let v = self.vox_lead_str.trim();
                    if !v.is_empty() && v.parse::<u16>().map(|n| n > 1000).unwrap_or(true) {
                        self.error = Some("VOX lead must be 0..1000 ms".into());
                        return false;
                    }
                    true
                }
                RadioKind::Sim => true,
            },
            WizardStep::PowerAndMode => {
                match self.tx_gain_str.trim().parse::<f32>() {
                    Ok(g) if (0.05..=1.0).contains(&g) => true,
                    _ => {
                        self.error = Some("TX audio gain must be between 0.05 and 1.00".into());
                        false
                    }
                }
            }
            WizardStep::Review => true,
        }
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> WizardOutcome {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            return WizardOutcome::Cancelled;
        }
        match key.code {
            KeyCode::Esc => return WizardOutcome::Cancelled,
            KeyCode::Tab | KeyCode::Down => {
                let n = self.field_count();
                if n > 0 {
                    self.field = (self.field + 1) % n;
                }
            }
            KeyCode::BackTab | KeyCode::Up => {
                let n = self.field_count();
                if n > 0 {
                    self.field = (self.field + n - 1) % n;
                }
            }
            KeyCode::Enter => {
                if self.step == WizardStep::Review {
                    return WizardOutcome::SaveAndLaunch;
                }
                if self.validate_current_step() {
                    self.step = self.step.next();
                    self.field = 0;
                }
            }
            KeyCode::Left => {
                if self.step == WizardStep::Review {
                    self.step = self.step.prev();
                    self.field = 0;
                } else {
                    self.cycle_selector(-1);
                }
            }
            KeyCode::Right => {
                self.cycle_selector(1);
            }
            KeyCode::Char(' ') => {
                if self.is_selector_field() {
                    self.cycle_selector(1);
                } else {
                    self.push_char(' ');
                }
            }
            KeyCode::Backspace => {
                if self.step == WizardStep::Review {
                    self.step = self.step.prev();
                    self.field = 0;
                } else {
                    self.pop_char();
                }
            }
            KeyCode::F(2) => {
                if self.step != WizardStep::Station {
                    self.error = None;
                    self.step = self.step.prev();
                    self.field = 0;
                }
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.push_char(c);
            }
            _ => {}
        }
        WizardOutcome::Continue
    }

    fn is_selector_field(&self) -> bool {
        match (self.step, self.field, self.radio) {
            (WizardStep::Radio, 0, _) => true,
            (WizardStep::Radio, 3, RadioKind::Tci) => true,
            (WizardStep::PowerAndMode, 0 | 2 | 3 | 4, _) => true,
            _ => false,
        }
    }

    fn cycle_selector(&mut self, dir: isize) {
        match (self.step, self.field) {
            (WizardStep::Radio, 0) => {
                let order = [
                    RadioKind::Tci,
                    RadioKind::Flex,
                    RadioKind::Hamlib,
                    RadioKind::Audio,
                    RadioKind::Sim,
                ];
                let idx = order.iter().position(|&r| r == self.radio).unwrap_or(0) as isize;
                let next = (idx + dir).rem_euclid(order.len() as isize) as usize;
                self.radio = order[next];
                self.field = 0;
            }
            (WizardStep::Radio, 3) if self.radio == RadioKind::Tci => {
                let n = SAMPLE_RATES.len() as isize;
                self.tci_sample_rate_idx =
                    (self.tci_sample_rate_idx as isize + dir).rem_euclid(n) as usize;
            }
            (WizardStep::PowerAndMode, 0) => {
                let next = (self.power_pct as isize + dir * 5).clamp(0, 100);
                self.power_pct = next as u8;
            }
            (WizardStep::PowerAndMode, 2) => {
                self.mode = match self.mode {
                    DigitalModeArg::Ft8 => DigitalModeArg::Ft4,
                    DigitalModeArg::Ft4 => DigitalModeArg::Ft8,
                };
            }
            (WizardStep::PowerAndMode, 3) => {
                let n = BANDS.len() as isize;
                self.band_idx = (self.band_idx as isize + dir).rem_euclid(n) as usize;
            }
            (WizardStep::PowerAndMode, 4) => {
                self.arm = !self.arm;
            }
            _ => {}
        }
    }

    fn push_char(&mut self, c: char) {
        match (self.step, self.field) {
            (WizardStep::Station, 0) => {
                if !c.is_whitespace() && self.call.len() < 14 {
                    self.call.push(c.to_ascii_uppercase());
                }
            }
            (WizardStep::Station, 1) => {
                if c.is_ascii_alphanumeric() && self.grid.len() < 4 {
                    self.grid.push(c.to_ascii_uppercase());
                }
            }
            (WizardStep::Radio, 1) => match self.radio {
                RadioKind::Tci => self.tci_url.push(c),
                RadioKind::Flex => self.flex_host.push(c),
                RadioKind::Hamlib => self.rigctld.push(c),
                RadioKind::Audio => self.audio_in.push(c),
                RadioKind::Sim => {}
            },
            (WizardStep::Radio, 2) => match self.radio {
                RadioKind::Tci if c.is_ascii_digit() && self.tci_trx.len() < 2 => {
                    self.tci_trx.push(c);
                }
                RadioKind::Flex if c.is_ascii_digit() && self.flex_slice.len() < 2 => {
                    self.flex_slice.push(c);
                }
                RadioKind::Hamlib | RadioKind::Audio => {
                    if self.radio == RadioKind::Hamlib {
                        self.audio_in.push(c)
                    } else {
                        self.audio_out.push(c)
                    }
                }
                _ => {}
            },
            (WizardStep::Radio, 3) => match self.radio {
                RadioKind::Flex if c.is_ascii_digit() && self.flex_dax_ch.len() < 2 => {
                    self.flex_dax_ch.push(c);
                }
                RadioKind::Hamlib => self.audio_out.push(c),
                RadioKind::Audio if c.is_ascii_digit() && self.vox_lead_str.len() < 4 => {
                    self.vox_lead_str.push(c);
                }
                _ => {}
            },
            (WizardStep::PowerAndMode, 0) if c.is_ascii_digit() => {
                let d = c.to_digit(10).unwrap() as u16;
                let next = (self.power_pct as u16 * 10 + d).min(100) as u8;
                self.power_pct = next;
            }
            (WizardStep::PowerAndMode, 1) if c.is_ascii_digit() || c == '.' => {
                if self.tx_gain_str.len() < 5 {
                    self.tx_gain_str.push(c);
                }
            }
            _ => {}
        }
    }

    fn pop_char(&mut self) {
        match (self.step, self.field) {
            (WizardStep::Station, 0) => {
                self.call.pop();
            }
            (WizardStep::Station, 1) => {
                self.grid.pop();
            }
            (WizardStep::Radio, 1) => match self.radio {
                RadioKind::Tci => {
                    self.tci_url.pop();
                }
                RadioKind::Flex => {
                    self.flex_host.pop();
                }
                RadioKind::Hamlib => {
                    self.rigctld.pop();
                }
                RadioKind::Audio => {
                    self.audio_in.pop();
                }
                RadioKind::Sim => {}
            },
            (WizardStep::Radio, 2) => match self.radio {
                RadioKind::Tci => {
                    self.tci_trx.pop();
                }
                RadioKind::Flex => {
                    self.flex_slice.pop();
                }
                RadioKind::Hamlib => {
                    self.audio_in.pop();
                }
                RadioKind::Audio => {
                    self.audio_out.pop();
                }
                RadioKind::Sim => {}
            },
            (WizardStep::Radio, 3) => match self.radio {
                RadioKind::Flex => {
                    self.flex_dax_ch.pop();
                }
                RadioKind::Hamlib => {
                    self.audio_out.pop();
                }
                RadioKind::Audio => {
                    self.vox_lead_str.pop();
                }
                _ => {}
            },
            (WizardStep::PowerAndMode, 0) => {
                self.power_pct /= 10;
            }
            (WizardStep::PowerAndMode, 1) => {
                self.tx_gain_str.pop();
            }
            _ => {}
        }
    }
}

fn centered_box(max_w: u16, max_h: u16, area: Rect) -> Rect {
    let w = max_w.min(area.width.saturating_sub(2)).max(20);
    let h = max_h.min(area.height.saturating_sub(2)).max(12);
    let x = area.x + (area.width.saturating_sub(w)) / 2;
    let y = area.y + (area.height.saturating_sub(h)) / 2;
    Rect::new(x, y, w, h)
}

fn field_line(label: &str, value: &str, active: bool, is_selector: bool) -> Line<'static> {
    let prefix = if active { " ▶ " } else { "   " };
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
    let rendered = if is_selector {
        format!(" ◀ {value} ▶ ")
    } else if active {
        format!(" {value}_ ")
    } else {
        format!(" {value} ")
    };
    Line::from(vec![
        Span::styled(format!("{prefix}{label:<20} "), label_style),
        Span::styled(rendered, val_style),
    ])
}

pub fn render_quickstart(frame: &mut Frame, st: &QuickStartState) {
    let area = frame.area();
    frame.render_widget(Clear, area);

    let popup = centered_box(76, 22, area);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Cyan))
        .title(Span::styled(
            format!(
                " F8nt Quick Start — Step {}/4 ",
                st.step.number()
            ),
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ));
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(2), // Step breadcrumb
            Constraint::Min(8),    // Form body
            Constraint::Length(2), // Error / status
            Constraint::Length(2), // Footer hints
        ])
        .split(inner);

    // Step breadcrumb
    let step_names = ["1. Station", "2. Radio", "3. Power & Mode", "4. Review"];
    let mut crumbs: Vec<Span> = vec![Span::raw(" ")];
    for (i, name) in step_names.iter().enumerate() {
        if i > 0 {
            crumbs.push(Span::styled("  →  ", Style::default().fg(Color::DarkGray)));
        }
        let style = if i + 1 == st.step.number() {
            Style::default()
                .fg(Color::Black)
                .bg(Color::Cyan)
                .add_modifier(Modifier::BOLD)
        } else if i + 1 < st.step.number() {
            Style::default().fg(Color::Green)
        } else {
            Style::default().fg(Color::DarkGray)
        };
        crumbs.push(Span::styled(format!(" {name} "), style));
    }
    frame.render_widget(Paragraph::new(Line::from(crumbs)), rows[0]);

    // Form body
    let mut body: Vec<Line> = Vec::new();
    match st.step {
        WizardStep::Station => {
            body.push(Line::from(Span::styled(
                " Welcome to F8nt! Let's save your station preferences.",
                Style::default().fg(Color::White),
            )));
            body.push(Line::from(""));
            body.push(field_line("Callsign", &st.call, st.field == 0, false));
            body.push(Line::from(""));
            body.push(field_line("4-char Grid Square", &st.grid, st.field == 1, false));
            body.push(Line::from(""));
            body.push(Line::from(Span::styled(
                " Tip: These are saved to your config file so you won't need CLI flags.",
                Style::default().fg(Color::DarkGray),
            )));
        }
        WizardStep::Radio => {
            let radio_label = match st.radio {
                RadioKind::Tci => "TCI (ExpertSDR / SunSDR / Thetis)",
                RadioKind::Flex => "FlexRadio SmartSDR (TCP + VITA-49 DAX)",
                RadioKind::Hamlib => "Hamlib (rigctld + Soundcard)",
                RadioKind::Audio => "Direct Soundcard (VOX / Manual)",
                RadioKind::Sim => "RF Simulator (No Hardware)",
            };
            body.push(Line::from(Span::styled(
                " Choose your radio connection (TCI is recommended for SDRs):",
                Style::default().fg(Color::White),
            )));
            body.push(Line::from(""));
            body.push(field_line("Radio Backend", radio_label, st.field == 0, true));
            body.push(Line::from(""));
            match st.radio {
                RadioKind::Tci => {
                    body.push(field_line("TCI WebSocket URL", &st.tci_url, st.field == 1, false));
                    body.push(field_line("TCI TRX Index", &st.tci_trx, st.field == 2, false));
                    let sr = format!("{} Hz", SAMPLE_RATES[st.tci_sample_rate_idx]);
                    body.push(field_line("Audio Sample Rate", &sr, st.field == 3, true));
                }
                RadioKind::Flex => {
                    body.push(field_line("Flex Host / auto", &st.flex_host, st.field == 1, false));
                    body.push(field_line("Slice Index (0=A)", &st.flex_slice, st.field == 2, false));
                    body.push(field_line("DAX Channel (1-8)", &st.flex_dax_ch, st.field == 3, false));
                }
                RadioKind::Hamlib => {
                    body.push(field_line("rigctld Host:Port", &st.rigctld, st.field == 1, false));
                    body.push(field_line("Audio In (optional)", &st.audio_in, st.field == 2, false));
                    body.push(field_line("Audio Out (optional)", &st.audio_out, st.field == 3, false));
                }
                RadioKind::Audio => {
                    body.push(field_line("Audio In (optional)", &st.audio_in, st.field == 1, false));
                    body.push(field_line("Audio Out (optional)", &st.audio_out, st.field == 2, false));
                    body.push(field_line("VOX Lead (ms)", &st.vox_lead_str, st.field == 3, false));
                    body.push(Line::from(Span::styled(
                        "   No CAT: set your radio to VOX; frequency changes are tracked locally.",
                        Style::default().fg(Color::Green),
                    )));
                }
                RadioKind::Sim => {
                    body.push(Line::from(Span::styled(
                        "   Virtual FT8 stations will call CQ and reply to your transmissions.",
                        Style::default().fg(Color::Green),
                    )));
                }
            }
        }
        WizardStep::PowerAndMode => {
            body.push(Line::from(Span::styled(
                " Set your default TX power, digital mode, and startup behavior:",
                Style::default().fg(Color::White),
            )));
            body.push(Line::from(""));
            let pwr_str = format!("{}%", st.power_pct);
            body.push(field_line("Radio RF Power", &pwr_str, st.field == 0, true));
            body.push(field_line("TX Audio Gain", &st.tx_gain_str, st.field == 1, false));
            let mode_str = match st.mode {
                DigitalModeArg::Ft8 => "FT8 (15s slots)",
                DigitalModeArg::Ft4 => "FT4 (7.5s slots)",
            };
            body.push(field_line("Default Mode", mode_str, st.field == 2, true));
            body.push(field_line(
                "Default Band",
                BANDS[st.band_idx].name,
                st.field == 3,
                true,
            ));
            let arm_str = if st.arm { "Yes (Armed)" } else { "No (Disarmed)" };
            body.push(field_line("Auto-Arm Queue", arm_str, st.field == 4, true));
        }
        WizardStep::Review => {
            let s = st.build_settings();
            body.push(Line::from(Span::styled(
                " Ready to save your preferences and start F8nt:",
                Style::default()
                    .fg(Color::Green)
                    .add_modifier(Modifier::BOLD),
            )));
            body.push(Line::from(""));
            body.push(Line::from(format!(
                "   Station:  {} [{}]",
                s.call, s.grid
            )));
            let radio_desc = match s.radio {
                RadioKind::Tci => format!("TCI  {} (trx {}, {} Hz)", s.tci_url, s.tci_trx, s.tci_sample_rate),
                RadioKind::Flex => format!("FlexRadio  {}:{} (slice {}, DAX {})", s.flex_host, s.flex_port, s.flex_slice, s.flex_dax_ch),
                RadioKind::Hamlib => format!("Hamlib  {}", s.rigctld),
                RadioKind::Audio => format!(
                    "Direct Soundcard (VOX)  in: {}  out: {}  lead: {} ms",
                    s.audio_in.as_deref().unwrap_or("default"),
                    s.audio_out.as_deref().unwrap_or("default"),
                    s.vox_lead_ms
                ),
                RadioKind::Sim => "RF Simulator".to_string(),
            };
            body.push(Line::from(format!("   Radio:    {radio_desc}")));
            body.push(Line::from(format!(
                "   Power:    {}%   TX Gain: {:.2}   Mode: {:?}   Band: {}",
                s.power.unwrap_or(25),
                s.tx_gain,
                s.mode,
                s.band.as_deref().unwrap_or("20M")
            )));
            body.push(Line::from(format!(
                "   Queue:    Auto-arm = {}   ADIF: {}",
                if s.arm { "Yes" } else { "No" },
                s.adif.display()
            )));
            body.push(Line::from(""));
            body.push(Line::from(Span::styled(
                format!("   Config file: {}", st.config_path.display()),
                Style::default().fg(Color::Cyan),
            )));
        }
    }
    frame.render_widget(Paragraph::new(body).wrap(Wrap { trim: false }), rows[1]);

    // Error line
    if let Some(ref err) = st.error {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                format!(" ! {err}"),
                Style::default()
                    .fg(Color::LightRed)
                    .add_modifier(Modifier::BOLD),
            ))),
            rows[2],
        );
    }

    // Footer hints
    let hint = match st.step {
        WizardStep::Review => "[Enter] Save & Launch   [Backspace/←] Back   [Esc] Cancel",
        WizardStep::Station => "[Tab/↑↓] Field   [Enter] Next Step   [Esc] Cancel",
        _ => "[Tab/↑↓] Field   [←/→/Space] Cycle   [Enter] Next   [F2] Back   [Esc] Cancel",
    };
    frame.render_widget(
        Paragraph::new(Line::from(Span::styled(
            hint,
            Style::default().fg(Color::Cyan),
        )))
        .alignment(Alignment::Center),
        rows[3],
    );
}

/// Run the interactive Quick Start wizard in an already-initialized Ratatui terminal.
/// Returns `Ok(Some(settings))` if saved, or `Ok(None)` if cancelled.
pub fn run_quickstart<B: ratatui::backend::Backend>(
    terminal: &mut Terminal<B>,
    initial: UserSettings,
    config_path: &Path,
) -> io::Result<Option<UserSettings>> {
    let mut state = QuickStartState::from_settings(initial, config_path.to_path_buf());
    loop {
        terminal.draw(|f| render_quickstart(f, &state))?;
        if event::poll(Duration::from_millis(50))? {
            if let Event::Key(k) = event::read()? {
                if k.kind == KeyEventKind::Press {
                    match state.handle_key(k) {
                        WizardOutcome::Continue => {}
                        WizardOutcome::SaveAndLaunch => {
                            let saved = state.build_settings();
                            saved.save(config_path)?;
                            return Ok(Some(saved));
                        }
                        WizardOutcome::Cancelled => return Ok(None),
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn quickstart_flow_builds_valid_settings_and_renders() {
        let mut st = QuickStartState::from_settings(
            UserSettings::default(),
            PathBuf::from("/tmp/f8nt-test-config.json"),
        );

        // Step 1: Enter callsign + grid
        for c in "w1aw".chars() {
            st.handle_key(key(KeyCode::Char(c)));
        }
        st.handle_key(key(KeyCode::Tab));
        for c in "fn31".chars() {
            st.handle_key(key(KeyCode::Char(c)));
        }
        assert_eq!(st.handle_key(key(KeyCode::Enter)), WizardOutcome::Continue);
        assert_eq!(st.step, WizardStep::Radio);

        // Step 2: Keep TCI (default), advance
        assert_eq!(st.handle_key(key(KeyCode::Enter)), WizardOutcome::Continue);
        assert_eq!(st.step, WizardStep::PowerAndMode);

        // Step 3: Bump power from 25% -> 35% (2x Right), toggle mode -> FT4
        st.handle_key(key(KeyCode::Right));
        st.handle_key(key(KeyCode::Right));
        assert_eq!(st.power_pct, 35);
        st.handle_key(key(KeyCode::Tab)); // tx_gain
        st.handle_key(key(KeyCode::Tab)); // mode
        st.handle_key(key(KeyCode::Right));
        assert_eq!(st.mode, DigitalModeArg::Ft4);
        assert_eq!(st.handle_key(key(KeyCode::Enter)), WizardOutcome::Continue);
        assert_eq!(st.step, WizardStep::Review);

        // Render Review screen in TestBackend
        let backend = TestBackend::new(90, 26);
        let mut term = Terminal::new(backend).unwrap();
        term.draw(|f| render_quickstart(f, &st)).unwrap();
        let buf = term.backend().buffer();
        let mut text = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                text.push_str(buf[(x, y)].symbol());
            }
        }
        assert!(text.contains("W1AW [FN31]"));
        assert!(text.contains("35%"));

        // Enter on Review -> SaveAndLaunch
        assert_eq!(
            st.handle_key(key(KeyCode::Enter)),
            WizardOutcome::SaveAndLaunch
        );
        let built = st.build_settings();
        assert_eq!(built.call, "W1AW");
        assert_eq!(built.grid, "FN31");
        assert_eq!(built.power, Some(35));
        assert_eq!(built.mode, DigitalModeArg::Ft4);
    }
}
