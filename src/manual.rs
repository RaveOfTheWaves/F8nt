//! The full-screen manual: the pages in `docs/manual`, built into the program and
//! reflowed to whatever width the screen has, so it reads on a phone too.

use std::sync::atomic::{AtomicUsize, Ordering};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};
use ratatui::Frame;

macro_rules! page {
    ($title:literal, $file:literal) => {
        ($title, include_str!(concat!("../docs/manual/", $file)))
    };
}

/// Pages in reading order: what an operator reaches for first comes first.
const PAGES: &[(&str, &str)] = &[
    page!("Keybindings", "keybindings.md"),
    page!("Command bar", "commands.md"),
    page!("Call queue and Run mode", "call-queue.md"),
    page!("Logbook", "logbook.md"),
    page!("TX safety and telemetry", "safety.md"),
    page!("Logging and integrations", "integrations.md"),
    page!("Heard Me", "heard-me.md"),
    page!("Getting started", "getting-started.md"),
    page!("Radio setup", "radio-setup.md"),
    page!("Command center", "command-center.md"),
    page!("CLI reference", "cli-reference.md"),
];

/// Text width and height last drawn: scrolling and search count screen lines.
static WIDTH: AtomicUsize = AtomicUsize::new(78);
static HEIGHT: AtomicUsize = AtomicUsize::new(20);

/// Where the reader is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ManualView {
    /// The open page; `None` shows the contents.
    pub page: Option<usize>,
    /// Highlighted contents row.
    pub sel: usize,
    /// First line shown of the open page.
    pub pos: usize,
    /// The search being typed.
    pub input: Option<String>,
    pub query: String,
    /// Line of the last search match on the open page.
    pub hit: Option<usize>,
    pub note: String,
}

#[derive(Debug, Clone)]
struct Row {
    text: String,
    style: Style,
    /// Set on the first line of a heading: its number within the page.
    heading: Option<usize>,
}

struct Entry {
    page: usize,
    /// `None` for the page itself.
    heading: Option<usize>,
    level: usize,
    title: String,
}

fn contents() -> Vec<Entry> {
    let mut out = Vec::new();
    for (page, (title, text)) in PAGES.iter().enumerate() {
        out.push(Entry { page, heading: None, level: 1, title: (*title).to_string() });
        let mut fenced = false;
        let mut n = 0;
        for line in text.lines() {
            if line.starts_with("```") {
                fenced = !fenced;
            }
            let level = line.chars().take_while(|c| *c == '#').count();
            if fenced || level < 2 || !line[level..].starts_with(' ') {
                continue;
            }
            out.push(Entry { page, heading: Some(n), level, title: plain(line[level..].trim()) });
            n += 1;
        }
    }
    out
}

/// Markdown inline marks removed: links keep their text.
fn plain(s: &str) -> String {
    let s = s.replace("**", "").replace('`', "").replace("\\<", "<").replace("\\>", ">");
    let mut out = String::new();
    let mut rest = s.as_str();
    while let Some(open) = rest.find('[') {
        let tail = &rest[open + 1..];
        let link = tail.find("](").and_then(|mid| {
            let end = tail[mid + 2..].find(')')?;
            Some((mid, mid + 2 + end))
        });
        match link {
            Some((mid, end)) if !tail[..mid].contains('[') => {
                out.push_str(&rest[..open]);
                out.push_str(&tail[..mid]);
                rest = &tail[end + 1..];
            }
            _ => {
                out.push_str(&rest[..=open]);
                rest = tail;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Word wrap, with `indent` spaces before every line after the first.
fn wrap(text: &str, width: usize, first: &str, indent: usize) -> Vec<String> {
    let width = width.max(8);
    let indent = indent.min(width / 2);
    let mut lines = Vec::new();
    let mut line = first.to_string();
    let mut empty = true;
    for word in text.split_whitespace() {
        let mut word: Vec<char> = word.chars().collect();
        loop {
            let used = line.chars().count() + usize::from(!empty);
            if used + word.len() <= width {
                if !empty {
                    line.push(' ');
                }
                line.extend(&word);
                empty = false;
                break;
            }
            if empty {
                // Longer than a line: split it.
                let room = width.saturating_sub(line.chars().count()).max(1).min(word.len());
                line.extend(&word[..room]);
                word.drain(..room);
            }
            lines.push(std::mem::replace(&mut line, " ".repeat(indent)));
            empty = true;
            if word.is_empty() {
                break;
            }
        }
    }
    if !empty || lines.is_empty() {
        lines.push(line);
    }
    lines
}

fn cells(line: &str) -> Vec<String> {
    let line = line.trim().replace("\\|", "\u{1}");
    let line = line.strip_prefix('|').unwrap_or(&line);
    let line = line.strip_suffix('|').unwrap_or(line);
    line.split('|').map(|c| plain(&c.replace('\u{1}', "|")).trim().to_string()).collect()
}

/// A table as columns when they fit, otherwise each row's first cell with the rest beside
/// or beneath it.
fn table(rows: &[Vec<String>], width: usize, out: &mut Vec<Row>) {
    let cols = rows.iter().map(Vec::len).max().unwrap_or(0);
    let widest: Vec<usize> = (0..cols)
        .map(|c| rows.iter().filter_map(|r| r.get(c)).map(|s| s.chars().count()).max().unwrap_or(0))
        .collect();
    let fits = widest.iter().sum::<usize>() + 2 * cols.saturating_sub(1) <= width;
    let first = widest.first().copied().unwrap_or(0);
    let head = Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD);
    let body = Style::default().fg(Color::White);
    let key = Style::default().fg(Color::Cyan);
    let mut push = |text: String, style| out.push(Row { text, style, heading: None });
    for (i, row) in rows.iter().enumerate() {
        let style = if i == 0 { head } else { body };
        if fits {
            let text: Vec<String> = row.iter().enumerate().map(|(c, s)| format!("{s:<w$}", w = widest[c])).collect();
            push(text.join("  ").trim_end().to_string(), style);
            continue;
        }
        // The column titles mean little once the columns are gone.
        if i == 0 {
            continue;
        }
        let lead = row.first().cloned().unwrap_or_default();
        let rest = row.iter().skip(1).filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join(" \u{b7} ");
        if first + 2 <= width / 3 {
            let lead = format!("{lead:<first$}  ");
            for line in wrap(&rest, width, &lead, first + 2) {
                push(line, body);
            }
        } else {
            for line in wrap(&lead, width, "", 2) {
                push(line, key);
            }
            for line in wrap(&rest, width, "    ", 4) {
                push(line, body);
            }
        }
    }
}

/// One page as screen lines `width` wide.
fn layout(page: usize, width: usize) -> Vec<Row> {
    let mut out: Vec<Row> = Vec::new();
    let mut headings = 0;
    let body = Style::default().fg(Color::White);
    let code = Style::default().fg(Color::Green);
    let mut lines = PAGES[page].1.lines().peekable();
    while let Some(line) = lines.next() {
        let trimmed = line.trim_start();
        if let Some(lang) = trimmed.strip_prefix("```") {
            let diagram = lang.trim() == "mermaid";
            if diagram {
                for text in wrap("(flow diagram: see the online manual)", width, "  ", 2) {
                    out.push(Row { text, style: code, heading: None });
                }
            }
            for inner in lines.by_ref() {
                if inner.trim_start().starts_with("```") {
                    break;
                }
                if diagram {
                    continue;
                }
                // Code keeps its spacing; only what overflows is cut into more lines.
                let chars: Vec<char> = format!("  {inner}").chars().collect();
                for part in chars.chunks(width.max(8)) {
                    out.push(Row { text: part.iter().collect(), style: code, heading: None });
                }
            }
            continue;
        }
        if trimmed.starts_with('|') {
            let mut rows = vec![cells(trimmed)];
            while let Some(next) = lines.peek().filter(|l| l.trim_start().starts_with('|')) {
                rows.push(cells(next));
                lines.next();
            }
            rows.retain(|r| !r.iter().all(|c| !c.is_empty() && c.chars().all(|ch| ch == '-' || ch == ':')));
            table(&rows, width, &mut out);
            continue;
        }
        if trimmed.starts_with("![") || trimmed.starts_with('<') || trimmed.starts_with("[\u{2190}") {
            continue;
        }
        if trimmed.is_empty() {
            if out.last().is_some_and(|r| !r.text.is_empty()) {
                out.push(Row { text: String::new(), style: body, heading: None });
            }
            continue;
        }
        let level = trimmed.chars().take_while(|c| *c == '#').count();
        if level > 0 && trimmed[level..].starts_with(' ') {
            let color = if level <= 2 { Color::Yellow } else { Color::Cyan };
            let style = Style::default().fg(color).add_modifier(Modifier::BOLD);
            let mut number = (level >= 2).then(|| {
                headings += 1;
                headings - 1
            });
            for text in wrap(&plain(trimmed[level..].trim()), width, "", 0) {
                out.push(Row { text, style, heading: number.take() });
            }
            continue;
        }
        let margin = line.len() - trimmed.len();
        let digits = trimmed.chars().take_while(char::is_ascii_digit).count();
        let (mark, text) = if let Some(t) = trimmed.strip_prefix("- ").or_else(|| trimmed.strip_prefix("* ")) {
            ("\u{2022} ".to_string(), t)
        } else if digits > 0 && trimmed[digits..].starts_with(". ") {
            (trimmed[..digits + 2].to_string(), &trimmed[digits + 2..])
        } else if let Some(t) = trimmed.strip_prefix('>') {
            ("  ".to_string(), t.trim_start())
        } else {
            (String::new(), trimmed)
        };
        let first = format!("{}{mark}", " ".repeat(margin));
        let indent = first.chars().count();
        for text in wrap(&plain(text), width, &first, indent) {
            out.push(Row { text, style: body, heading: None });
        }
    }
    out
}

/// The next line containing `query`, after line `after` of `page` and on through the
/// other pages, wrapping round.
fn find(query: &str, page: usize, after: Option<usize>, width: usize) -> Option<(usize, usize)> {
    let needle = query.to_lowercase();
    for step in 0..=PAGES.len() {
        let p = (page + step) % PAGES.len();
        let from = match after {
            Some(line) if step == 0 => line + 1,
            _ => 0,
        };
        let found = layout(p, width).iter().enumerate().skip(from).find(|(_, r)| r.text.to_lowercase().contains(&needle)).map(|(i, _)| i);
        if let Some(line) = found {
            return Some((p, line));
        }
    }
    None
}

impl ManualView {
    /// Open the contents, or go straight to the first match for `query`.
    pub fn open(query: &str) -> Self {
        let mut v = Self { query: query.trim().to_string(), ..Self::default() };
        if !v.query.is_empty() {
            v.search_next();
        }
        v
    }

    fn scroll_to(&mut self, line: usize) {
        let Some(page) = self.page else { return };
        let len = layout(page, WIDTH.load(Ordering::Relaxed)).len();
        self.pos = line.min(len.saturating_sub(HEIGHT.load(Ordering::Relaxed)));
    }

    fn open_page(&mut self, page: usize, heading: Option<usize>) {
        (self.page, self.pos, self.hit) = (Some(page), 0, None);
        self.note.clear();
        if let Some(h) = heading {
            let rows = layout(page, WIDTH.load(Ordering::Relaxed));
            if let Some(line) = rows.iter().position(|r| r.heading == Some(h)) {
                self.scroll_to(line);
            }
        }
    }

    fn search_next(&mut self) {
        if self.query.is_empty() {
            self.note = "/ to search".into();
            return;
        }
        let page = self.page.unwrap_or(0);
        match find(&self.query, page, self.page.and(self.hit), WIDTH.load(Ordering::Relaxed)) {
            Some((page, line)) => {
                (self.page, self.hit) = (Some(page), Some(line));
                // A little context above the match.
                self.scroll_to(line.saturating_sub(2));
                self.note.clear();
            }
            None => self.note = format!("\"{}\" not found", self.query),
        }
    }

    /// Returns `None` when the manual should close.
    pub fn key(mut self, key: KeyEvent) -> Option<Self> {
        if let Some(mut text) = self.input.take() {
            match key.code {
                KeyCode::Enter => {
                    self.query = text.trim().to_string();
                    self.hit = None;
                    self.search_next();
                }
                KeyCode::Esc => {}
                KeyCode::Backspace => {
                    text.pop();
                    self.input = Some(text);
                }
                KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                    text.push(c);
                    self.input = Some(text);
                }
                _ => self.input = Some(text),
            }
            return Some(self);
        }
        let step = HEIGHT.load(Ordering::Relaxed).saturating_sub(2).max(1);
        match key.code {
            KeyCode::Char('q') | KeyCode::Char('i') | KeyCode::Char('I') => return None,
            KeyCode::Char('/') => self.input = Some(String::new()),
            KeyCode::Char('n') => self.search_next(),
            code => match self.page {
                None => {
                    let entries = contents();
                    let last = entries.len() - 1;
                    match code {
                        KeyCode::Esc => return None,
                        KeyCode::Up | KeyCode::Char('k') => self.sel = self.sel.saturating_sub(1),
                        KeyCode::Down | KeyCode::Char('j') => self.sel = (self.sel + 1).min(last),
                        KeyCode::PageUp => self.sel = self.sel.saturating_sub(step),
                        KeyCode::PageDown | KeyCode::Char(' ') => self.sel = (self.sel + step).min(last),
                        KeyCode::Home | KeyCode::Char('g') => self.sel = 0,
                        KeyCode::End | KeyCode::Char('G') => self.sel = last,
                        KeyCode::Enter | KeyCode::Right => {
                            let e = &entries[self.sel.min(last)];
                            self.open_page(e.page, e.heading);
                        }
                        _ => {}
                    }
                }
                Some(page) => match code {
                    KeyCode::Esc | KeyCode::Backspace => {
                        self.sel = contents().iter().position(|e| e.page == page).unwrap_or(0);
                        self.page = None;
                        self.note.clear();
                    }
                    KeyCode::Up | KeyCode::Char('k') => self.scroll_to(self.pos.saturating_sub(1)),
                    KeyCode::Down | KeyCode::Char('j') => self.scroll_to(self.pos + 1),
                    KeyCode::PageUp | KeyCode::Char('b') => self.scroll_to(self.pos.saturating_sub(step)),
                    KeyCode::PageDown | KeyCode::Char(' ') => self.scroll_to(self.pos + step),
                    KeyCode::Home | KeyCode::Char('g') => self.scroll_to(0),
                    KeyCode::End | KeyCode::Char('G') => self.scroll_to(usize::MAX),
                    KeyCode::Right | KeyCode::Char(']') => self.open_page((page + 1) % PAGES.len(), None),
                    KeyCode::Left | KeyCode::Char('[') => self.open_page((page + PAGES.len() - 1) % PAGES.len(), None),
                    _ => {}
                },
            },
        }
        Some(self)
    }
}

/// Draw the manual over the whole screen.
pub fn render(frame: &mut Frame, area: Rect, view: &ManualView, transmitting: bool) {
    frame.render_widget(Clear, area);
    let title = match view.page {
        Some(p) => format!(" Manual: {} ({}/{}) ", PAGES[p].0, p + 1, PAGES.len()),
        None => " F8nt Manual ".to_string(),
    };
    let accent = Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD);
    let mut block = Block::default().borders(Borders::ALL).border_style(Style::default().fg(Color::Cyan)).title(Span::styled(title, accent));
    if transmitting {
        let red = Style::default().fg(Color::Black).bg(Color::Red).add_modifier(Modifier::BOLD);
        block = block.title_bottom(Span::styled(" ON AIR  H:Halt ", red));
    }
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.height < 3 || inner.width < 10 {
        return;
    }
    let (width, height) = (inner.width as usize, inner.height as usize - 1);
    WIDTH.store(width, Ordering::Relaxed);
    HEIGHT.store(height, Ordering::Relaxed);
    let picked = Style::default().fg(Color::Black).bg(Color::Cyan).add_modifier(Modifier::BOLD);

    let lines: Vec<Line> = match view.page {
        None => {
            let entries = contents();
            let top = view.sel.saturating_sub(height - 1);
            entries
                .iter()
                .enumerate()
                .skip(top)
                .take(height)
                .map(|(i, e)| {
                    let text = format!("{}{}", "  ".repeat(e.level - 1), e.title);
                    let style = match e.level {
                        _ if i == view.sel => picked,
                        1 => Style::default().fg(Color::Yellow).add_modifier(Modifier::BOLD),
                        _ => Style::default().fg(Color::White),
                    };
                    Line::from(Span::styled(text, style))
                })
                .collect()
        }
        Some(page) => {
            let rows = layout(page, width);
            let top = view.pos.min(rows.len().saturating_sub(height));
            rows.into_iter()
                .enumerate()
                .skip(top)
                .take(height)
                .map(|(i, r)| {
                    let style = if view.hit == Some(i) { picked } else { r.style };
                    Line::from(Span::styled(r.text, style))
                })
                .collect()
        }
    };
    frame.render_widget(Paragraph::new(lines), Rect { height: height as u16, ..inner });

    let hint = match (&view.input, view.page) {
        (Some(text), _) => format!("/{text}_"),
        _ if !view.note.is_empty() => view.note.clone(),
        (None, None) => "Enter:Open /:Search q:Close".to_string(),
        (None, Some(_)) => "\u{2190}\u{2192}:Page /:Find n:Next Esc:Contents q:Close".to_string(),
    };
    let foot = Rect { y: inner.y + inner.height - 1, height: 1, ..inner };
    frame.render_widget(Paragraph::new(hint).style(accent), foot);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(v: ManualView, code: KeyCode) -> ManualView {
        v.key(KeyEvent::new(code, KeyModifiers::NONE)).expect("still open")
    }

    #[test]
    fn every_page_fits_a_phone_and_a_desktop() {
        for width in [20, 46, 118] {
            for (page, (title, _)) in PAGES.iter().enumerate() {
                let rows = layout(page, width);
                assert!(rows.len() > 5, "{title} is empty");
                for r in &rows {
                    assert!(r.text.chars().count() <= width, "{title} at {width}: {:?}", r.text);
                }
            }
        }
    }

    #[test]
    fn contents_headings_all_land_on_their_page() {
        for e in contents().iter().filter(|e| e.heading.is_some()) {
            let found = layout(e.page, 46).iter().any(|r| r.heading == e.heading);
            assert!(found, "{} has no line", e.title);
        }
    }

    #[test]
    fn markdown_marks_are_removed() {
        assert_eq!(plain("**Run** `:act` ([details](a.md#b)) [x]"), "Run :act (details) [x]");
        assert_eq!(cells(r"| `:am max <N\|unlimited>` | size |"), [":am max <N|unlimited>", "size"]);
    }

    #[test]
    fn open_search_and_close() {
        let v = press(ManualView::default(), KeyCode::Enter);
        assert_eq!(v.page, Some(0));
        let v = press(press(v, KeyCode::Right), KeyCode::Esc);
        assert_eq!(v.page, None);
        assert_eq!(contents()[v.sel].page, 1);

        let v = ManualView::open("special event");
        assert!(v.page.is_some() && v.hit.is_some(), "{v:?}");
        let again = press(v.clone(), KeyCode::Char('n'));
        assert_ne!((again.page, again.hit), (v.page, v.hit));
        assert!(ManualView::open("zzzqqq").note.contains("not found"));
        assert!(v.key(KeyEvent::new(KeyCode::Char('q'), KeyModifiers::NONE)).is_none());
    }
}
