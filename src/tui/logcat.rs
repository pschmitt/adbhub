//! The Logcat tab: a live, filterable view of the device log.

use std::collections::VecDeque;
use std::time::Instant;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style as Sty};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use super::layout;
use super::view::{Theme, centered, hints, split_line};
use crate::logcat::cli::{level_paint, tag_paint};
use crate::logcat::{Query, filter::TextQuery, model::Entry, model::Level, stream::Item};
use crate::style::{Glyph, Paint};

/// Entries kept per device.
const KEEP: usize = 5000;

pub fn paint_color(p: Paint) -> Color {
    match p {
        Paint::Red => Color::Red,
        Paint::Green => Color::Green,
        Paint::Yellow => Color::Yellow,
        Paint::Cyan => Color::Cyan,
        Paint::Blue => Color::LightBlue,
        Paint::Magenta | Paint::BoldMagenta => Color::Magenta,
        Paint::Gray | Paint::Dim => Color::Indexed(245),
        Paint::Bold => Color::Reset,
    }
}

fn level_style(th: &Theme, level: Level) -> Sty {
    let s = th.color(paint_color(level_paint(level)));
    if level >= Level::F {
        s.add_modifier(Modifier::BOLD)
    } else {
        s
    }
}

/// What the filter popup and the toolbar edit; becomes the stream's query.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Opts {
    pub level: Option<Level>,
    pub apps: Vec<String>,
    pub tag: String,
    pub since: String,
}

impl Opts {
    pub fn to_query(&self) -> Query {
        let some = |s: &str| (!s.trim().is_empty()).then(|| s.trim().to_owned());
        Query {
            app: (!self.apps.is_empty()).then(|| self.apps.join(",")),
            level: self.level.map(|l| l.as_char().to_string()),
            tag: some(&self.tag),
            since: some(&self.since),
            ..Query::default()
        }
    }
}

/// The filter popup.
#[derive(Debug, Clone, Default)]
pub struct Popup {
    /// 0 level, 1 app, 2 tag, 3 since.
    pub field: usize,
    pub opts: Opts,
    pub app_input: String,
    pub app_sel: usize,
}

const FIELDS: usize = 4;

/// Apps whose package or label contains the letters of `query` in order,
/// best (substring, then earliest) first.
pub fn fuzzy_apps<'a>(catalog: &'a [(String, String)], query: &str) -> Vec<&'a (String, String)> {
    let q: Vec<char> = query
        .to_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    let mut hits: Vec<(usize, &(String, String))> = catalog
        .iter()
        .filter_map(|app| {
            let mut best: Option<usize> = None;
            for hay in [&app.0, &app.1] {
                let hay = hay.to_lowercase();
                if q.is_empty() {
                    best = Some(1000);
                } else if let Some(pos) = hay.find(&q.iter().collect::<String>()) {
                    best = Some(best.map_or(pos, |b| b.min(pos)));
                } else {
                    let mut it = hay.chars();
                    if q.iter().all(|c| it.any(|h| h == *c)) {
                        best = Some(best.map_or(500, |b| b.min(500)));
                    }
                }
            }
            best.map(|s| (s, app))
        })
        .collect();
    hits.sort_by_key(|(s, app)| (*s, app.0.to_lowercase()));
    hits.into_iter().map(|(_, a)| a).collect()
}

/// What a key in the Logcat tab asks the event loop to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogAction {
    None,
    /// New filters: restart the stream.
    Restart,
    /// Empty the device's log buffers.
    ClearDevice,
    /// Back to the device list.
    Back,
}

pub struct LogView {
    pub entries: VecDeque<Entry>,
    pub opts: Opts,
    /// `(label, package)` of the device's apps, for the app picker.
    pub catalog: Vec<(String, String)>,
    pub follow: bool,
    /// Entries above the newest one that is shown.
    pub scroll: usize,
    /// Paused: shows entries up to this sequence number only.
    pub frozen: Option<u64>,
    pub search: String,
    pub searching: bool,
    pub query: Option<TextQuery>,
    pub popup: Option<Popup>,
    pub confirm_clear: bool,
    pub dropped: u64,
    /// "streaming", "ended" or an error.
    pub status: String,
    pub failed: bool,
    pub received: u64,
    rate: (Instant, u64, u64),
    pub rx: Option<mpsc::Receiver<Item>>,
    pub task: Option<JoinHandle<()>>,
    /// Rows the body had at the last draw, for paging.
    pub page: usize,
}

impl Drop for LogView {
    fn drop(&mut self) {
        if let Some(t) = self.task.take() {
            t.abort();
        }
    }
}

impl Default for LogView {
    fn default() -> Self {
        Self::new()
    }
}

impl LogView {
    pub fn new() -> Self {
        Self {
            entries: VecDeque::new(),
            opts: Opts::default(),
            catalog: Vec::new(),
            follow: true,
            scroll: 0,
            frozen: None,
            search: String::new(),
            searching: false,
            query: None,
            popup: None,
            confirm_clear: false,
            dropped: 0,
            status: "starting".into(),
            failed: false,
            received: 0,
            rate: (Instant::now(), 0, 0),
            rx: None,
            task: None,
            page: 10,
        }
    }

    /// Replace the stream (new filters): the view starts empty.
    pub fn attach(&mut self, rx: mpsc::Receiver<Item>, task: JoinHandle<()>) {
        if let Some(t) = self.task.take() {
            t.abort();
        }
        self.entries.clear();
        self.scroll = 0;
        self.follow = true;
        self.frozen = None;
        self.dropped = 0;
        self.received = 0;
        self.failed = false;
        self.status = "streaming".into();
        self.rx = Some(rx);
        self.task = Some(task);
    }

    pub fn fail(&mut self, text: impl Into<String>) {
        self.status = text.into();
        self.failed = true;
    }

    /// Take what the stream delivered; true when something changed.
    pub fn pump(&mut self) -> bool {
        let Some(rx) = self.rx.as_mut() else {
            return false;
        };
        let mut changed = false;
        let mut added = 0;
        loop {
            match rx.try_recv() {
                Ok(Item::Entries(batch)) => {
                    added += batch.len();
                    self.received += batch.len() as u64;
                    self.entries.extend(batch);
                    changed = true;
                }
                Ok(Item::Dropped(n)) => {
                    self.dropped += n;
                    changed = true;
                }
                Ok(Item::Error(e)) => {
                    self.status = e;
                    self.failed = true;
                    changed = true;
                }
                Ok(Item::End) => {
                    self.status = "ended".into();
                    changed = true;
                }
                Err(mpsc::error::TryRecvError::Empty) => break,
                Err(mpsc::error::TryRecvError::Disconnected) => {
                    if !self.failed && self.status == "streaming" {
                        self.status = "ended".into();
                    }
                    self.rx = None;
                    changed = true;
                    break;
                }
            }
        }
        while self.entries.len() > KEEP {
            self.entries.pop_front();
        }
        if !self.follow && added > 0 {
            self.scroll = (self.scroll + added).min(self.entries.len().saturating_sub(1));
        }
        changed
    }

    pub fn running(&self) -> bool {
        self.rx.is_some()
    }

    /// Lines per second over the last seconds.
    pub fn rate(&mut self) -> u64 {
        let (at, base, last) = self.rate;
        let secs = at.elapsed().as_secs_f64();
        if secs >= 2.0 {
            let r = ((self.received - base) as f64 / secs).round() as u64;
            self.rate = (Instant::now(), self.received, r);
            r
        } else {
            last
        }
    }

    fn shown(&self, e: &Entry) -> bool {
        if self.frozen.is_some_and(|seq| e.seq > seq) {
            return false;
        }
        self.query
            .as_ref()
            .is_none_or(|q| q.is_match(&e.msg) || q.is_match(&e.tag))
    }

    /// Indexes of the entries on show, oldest first.
    pub fn visible(&self) -> Vec<usize> {
        (0..self.entries.len())
            .filter(|&i| self.shown(&self.entries[i]))
            .collect()
    }

    pub fn set_search(&mut self, text: &str) {
        self.search = text.to_owned();
        self.query = if text.is_empty() {
            None
        } else {
            TextQuery::parse(text).ok()
        };
        self.scroll = 0;
        self.follow = true;
    }

    fn scroll_up(&mut self, n: usize) {
        let max = self.visible().len().saturating_sub(1);
        self.scroll = (self.scroll + n).min(max);
        self.follow = self.scroll == 0;
    }

    fn scroll_down(&mut self, n: usize) {
        self.scroll = self.scroll.saturating_sub(n);
        self.follow = self.scroll == 0;
    }

    pub fn key(&mut self, key: KeyEvent) -> LogAction {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if key.code == KeyCode::F(12) || (ctrl && matches!(key.code, KeyCode::Char(']' | '5'))) {
            return LogAction::Back;
        }
        if self.popup.is_some() {
            return self.popup_key(key);
        }
        if self.searching {
            match key.code {
                KeyCode::Esc => {
                    self.searching = false;
                    self.set_search("");
                }
                KeyCode::Enter => self.searching = false,
                KeyCode::Backspace => {
                    let mut s = self.search.clone();
                    s.pop();
                    self.set_search(&s);
                }
                KeyCode::Char(c) if !ctrl => {
                    let mut s = self.search.clone();
                    s.push(c);
                    self.set_search(&s);
                }
                _ => {}
            }
            return LogAction::None;
        }
        if self.confirm_clear {
            self.confirm_clear = false;
            return if matches!(key.code, KeyCode::Char('y' | 'Y') | KeyCode::Enter) {
                LogAction::ClearDevice
            } else {
                LogAction::None
            };
        }
        let page = self.page.max(2) / 2;
        match key.code {
            KeyCode::Char('/') => self.searching = true,
            KeyCode::Esc if !self.search.is_empty() => self.set_search(""),
            KeyCode::Esc => return LogAction::Back,
            KeyCode::Char('f') => {
                self.popup = Some(Popup {
                    opts: self.opts.clone(),
                    ..Popup::default()
                });
            }
            KeyCode::Char('p') => {
                self.frozen = match self.frozen {
                    Some(_) => None,
                    None => Some(self.entries.back().map_or(0, |e| e.seq)),
                };
            }
            KeyCode::Char('c') => {
                self.entries.clear();
                self.scroll = 0;
                self.follow = true;
                if self.frozen.is_some() {
                    self.frozen = Some(0);
                }
            }
            KeyCode::Char('C') => self.confirm_clear = true,
            KeyCode::PageUp => self.scroll_up(page),
            KeyCode::PageDown => self.scroll_down(page),
            KeyCode::Up | KeyCode::Char('k') => self.scroll_up(1),
            KeyCode::Down | KeyCode::Char('j') => self.scroll_down(1),
            KeyCode::Home | KeyCode::Char('g') => self.scroll_up(usize::MAX / 2),
            KeyCode::End | KeyCode::Char('G') => {
                self.scroll = 0;
                self.follow = true;
            }
            _ => {}
        }
        LogAction::None
    }

    fn popup_key(&mut self, key: KeyEvent) -> LogAction {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let Some(p) = self.popup.as_mut() else {
            return LogAction::None;
        };
        match key.code {
            KeyCode::Esc => {
                self.popup = None;
                return LogAction::None;
            }
            KeyCode::Tab => p.field = (p.field + 1) % FIELDS,
            KeyCode::BackTab => p.field = (p.field + FIELDS - 1) % FIELDS,
            _ => {}
        }
        match (p.field, key.code) {
            (_, KeyCode::Tab | KeyCode::BackTab) => {}
            (0, KeyCode::Left | KeyCode::Right) => {
                let order: Vec<Option<Level>> = std::iter::once(None)
                    .chain(Level::ALL[..6].iter().copied().map(Some))
                    .collect();
                let at = order.iter().position(|l| *l == p.opts.level).unwrap_or(0);
                let next = if key.code == KeyCode::Right {
                    (at + 1) % order.len()
                } else {
                    (at + order.len() - 1) % order.len()
                };
                p.opts.level = order[next];
            }
            (0, KeyCode::Char(c)) if !ctrl => {
                p.opts.level = Level::parse(&c.to_string()).or(p.opts.level);
            }
            (0, KeyCode::Backspace | KeyCode::Delete) => p.opts.level = None,
            (0, KeyCode::Enter) | (2 | 3, KeyCode::Enter) => return self.apply_popup(),
            (1, KeyCode::Enter) => {
                if p.app_input.is_empty() {
                    return self.apply_popup();
                }
                let pick = fuzzy_apps(&self.catalog, &p.app_input)
                    .get(p.app_sel)
                    .map(|a| a.1.clone())
                    .or_else(|| {
                        // Not in the list: take the text as a package name.
                        p.app_input.contains('.').then(|| p.app_input.clone())
                    });
                if let Some(pkg) = pick
                    && !p.opts.apps.contains(&pkg)
                {
                    p.opts.apps.push(pkg);
                }
                p.app_input.clear();
                p.app_sel = 0;
            }
            (1, KeyCode::Down) => p.app_sel += 1,
            (1, KeyCode::Up) => p.app_sel = p.app_sel.saturating_sub(1),
            (1, KeyCode::Backspace) => {
                if p.app_input.pop().is_none() {
                    p.opts.apps.pop();
                }
                p.app_sel = 0;
            }
            (1, KeyCode::Char(c)) if !ctrl => {
                p.app_input.push(c);
                p.app_sel = 0;
            }
            (n @ (2 | 3), KeyCode::Char('u')) if ctrl => {
                if n == 2 {
                    p.opts.tag.clear()
                } else {
                    p.opts.since.clear()
                }
            }
            (2, KeyCode::Backspace) => {
                p.opts.tag.pop();
            }
            (2, KeyCode::Char(c)) if !ctrl => p.opts.tag.push(c),
            (3, KeyCode::Backspace) => {
                p.opts.since.pop();
            }
            (3, KeyCode::Char(c)) if !ctrl => p.opts.since.push(c),
            _ => {}
        }
        LogAction::None
    }

    fn apply_popup(&mut self) -> LogAction {
        let Some(p) = self.popup.take() else {
            return LogAction::None;
        };
        let changed = p.opts != self.opts;
        self.opts = p.opts;
        if changed {
            LogAction::Restart
        } else {
            LogAction::None
        }
    }
}

// ---- drawing ------------------------------------------------------------------

/// `text` with the search matches highlighted.
fn highlight<'a>(text: &'a str, q: Option<&TextQuery>, base: Sty, th: &Theme) -> Vec<Span<'a>> {
    let Some(q) = q else {
        return vec![Span::styled(text, base)];
    };
    let ranges = q.ranges(text);
    if ranges.is_empty() {
        return vec![Span::styled(text, base)];
    }
    let hit = if th.st.color {
        base.bg(Color::Indexed(238))
            .add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
    } else {
        base.add_modifier(Modifier::REVERSED)
    };
    let mut spans = Vec::new();
    let mut at = 0;
    for (a, b) in ranges {
        if a < at || !text.is_char_boundary(a) || !text.is_char_boundary(b) {
            continue;
        }
        spans.push(Span::styled(&text[at..a], base));
        spans.push(Span::styled(&text[a..b], hit));
        at = b;
    }
    spans.push(Span::styled(&text[at..], base));
    spans
}

/// Which columns of a log line a pane of a given width keeps: the process (or
/// package) goes first, then the milliseconds and the clock, and the tag narrows,
/// until only the level and the message are left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Cols {
    who: bool,
    time: Time,
    /// Longest tag shown; `None` drops the tag.
    tag: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Time {
    Full,
    Clock,
    None,
}

impl Cols {
    fn for_width(w: usize) -> Cols {
        Cols {
            who: w >= 80,
            time: match w {
                64.. => Time::Full,
                48.. => Time::Clock,
                _ => Time::None,
            },
            tag: match w {
                100.. => Some(usize::MAX),
                32.. => Some((w / 4).clamp(6, 24)),
                _ => None,
            },
        }
    }
}

/// The rows of one entry, wrapped to `w` cells: later rows hang under the message.
fn entry_rows<'a>(th: &Theme, e: &'a Entry, q: Option<&TextQuery>, w: usize) -> Vec<Line<'a>> {
    let cols = Cols::for_width(w);
    let lvl = level_style(th, e.level);
    let who = e.pkg.as_deref().map_or_else(
        || {
            if e.pid == 0 {
                String::new()
            } else {
                e.pid.to_string()
            }
        },
        str::to_owned,
    );
    let base = if e.crash {
        lvl.add_modifier(Modifier::BOLD)
    } else {
        lvl
    };
    let mut rows = Vec::new();
    for (i, text) in e.msg.split('\n').enumerate() {
        let mut spans: Vec<Span> = Vec::new();
        if i == 0 {
            if e.ts.year != 0 && cols.time != Time::None {
                let t = e.ts.time();
                let t = if cols.time == Time::Clock {
                    &t[..8]
                } else {
                    &t
                };
                spans.push(Span::styled(t.to_owned(), th.dim()));
                spans.push(Span::raw(" "));
            }
            spans.push(Span::styled(
                e.level.to_string(),
                lvl.add_modifier(Modifier::BOLD),
            ));
            spans.push(Span::raw(" "));
            if e.crash && th.st.icons {
                spans.push(Span::styled(Glyph::Bug.icon(), th.color(Color::Red)));
                spans.push(Span::raw(" "));
            }
            if cols.who && !who.is_empty() {
                spans.push(Span::styled(who.clone(), th.dim()));
                spans.push(Span::styled("/", th.dim()));
            }
            if let Some(max) = cols.tag {
                spans.push(Span::styled(
                    crate::tui::layout::clip(&e.tag, max),
                    th.color(paint_color(tag_paint(&e.tag))),
                ));
                spans.push(Span::styled(": ", th.dim()));
            }
        } else {
            spans.push(Span::raw("    "));
        }
        let prefix = crate::tui::layout::text_width(&spans);
        // The first chunk shares its row with the prefix; the rest hang by four.
        let first = w.saturating_sub(prefix);
        let chunks = crate::tui::layout::wrap_chars(text, first, w.saturating_sub(4));
        for (n, chunk) in chunks.into_iter().enumerate() {
            let mut row = if n == 0 {
                std::mem::take(&mut spans)
            } else {
                vec![Span::raw("    ")]
            };
            row.extend(highlight(chunk, q, base, th));
            rows.push(Line::from(row));
        }
    }
    rows
}

pub fn draw(f: &mut Frame<'_>, th: &Theme, view: &mut LogView, area: Rect) {
    let [head, body, foot] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(1),
    ])
    .areas(area);
    view.page = body.height as usize;

    // Header: state on the left, active filters on the right.
    let rate = view.rate();
    let state = if view.failed {
        Span::styled(view.status.clone(), th.color(Color::Red))
    } else if view.frozen.is_some() {
        Span::styled("paused", th.color(Color::Yellow))
    } else if view.running() {
        Span::styled(view.status.clone(), th.color(Color::Green))
    } else {
        Span::styled(view.status.clone(), th.dim())
    };
    let mut left = vec![
        Span::styled(th.st.with_icon(Glyph::Dot, ""), th.dim()),
        state,
        Span::styled(
            format!(" · {} lines · {rate}/s", view.entries.len()),
            th.dim(),
        ),
    ];
    if view.dropped > 0 {
        left.push(Span::styled(
            format!(" · {} dropped", view.dropped),
            th.color(Color::Yellow),
        ));
    }
    let mut right: Vec<Span> = Vec::new();
    if let Some(l) = view.opts.level {
        right.push(Span::styled(format!("level ≥{l}  "), th.accent()));
    }
    if !view.opts.apps.is_empty() {
        right.push(Span::styled(
            format!("app {}  ", view.opts.apps.join(",")),
            th.accent(),
        ));
    }
    if !view.opts.tag.is_empty() {
        right.push(Span::styled(
            format!("tag {}  ", view.opts.tag),
            th.accent(),
        ));
    }
    if !view.opts.since.is_empty() {
        right.push(Span::styled(
            format!("since {}  ", view.opts.since),
            th.accent(),
        ));
    }
    // The filters give way when the line is short.
    let hw = head.width as usize;
    let spans = if layout::text_width(&left) + layout::text_width(&right) < hw {
        split_line(left, right, hw)
    } else {
        layout::clip_spans(left, hw)
    };
    f.render_widget(Paragraph::new(Line::from(spans)), head);

    // Body: the newest rows that fit, `scroll` entries up.
    let vis = view.visible();
    if vis.is_empty() {
        let text = if view.failed {
            view.status.clone()
        } else if view.search.is_empty() {
            "Waiting for log lines".to_owned()
        } else {
            format!("Nothing matches “{}”", view.search)
        };
        f.render_widget(centered(vec![Line::styled(text, th.dim())], body), body);
    } else {
        let end = vis.len().saturating_sub(view.scroll).max(1);
        let mut rows: Vec<Line> = Vec::new();
        for &i in vis[..end].iter().rev() {
            let mut r = entry_rows(
                th,
                &view.entries[i],
                view.query.as_ref(),
                body.width as usize,
            );
            r.reverse();
            rows.extend(r);
            if rows.len() >= body.height as usize {
                break;
            }
        }
        rows.reverse();
        let skip = rows.len().saturating_sub(body.height as usize);
        let shown: Vec<Line> = rows.into_iter().skip(skip).collect();
        f.render_widget(Paragraph::new(shown), body);
    }

    // Footer: search box, a question, or the keys.
    let line = if view.confirm_clear {
        hints(
            th,
            &[("y", "clear the device's log buffers"), ("n", "cancel")],
        )
    } else if view.searching {
        Line::from(vec![
            Span::styled("/ ", th.accent()),
            Span::raw(view.search.clone()),
            Span::styled("▏", th.accent()),
            Span::styled("   ⏎ keep · esc clear · /re/ for a regex", th.dim()),
        ])
    } else if view.popup.is_some() {
        hints(th, &[("tab", "field"), ("⏎", "apply"), ("esc", "cancel")])
    } else {
        layout::hints_fit(
            th,
            &[
                ("/", "search", 1),
                ("f", "filter", 2),
                (
                    "p",
                    if view.frozen.is_some() {
                        "resume"
                    } else {
                        "pause"
                    },
                    3,
                ),
                ("c", "clear view", 4),
                ("C", "clear device", 4),
                ("pgup/pgdn", "scroll", 5),
                ("end", "follow", 6),
                ("^]", "list", 0),
            ],
            foot.width as usize,
        )
    };
    f.render_widget(Paragraph::new(line), foot);

    if let Some(p) = view.popup.clone() {
        draw_popup(f, th, view, &p, area);
    }
}

fn draw_popup(f: &mut Frame<'_>, th: &Theme, view: &LogView, p: &Popup, area: Rect) {
    let rect = layout::popup(area, 60, 14);
    f.render_widget(Clear, rect);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(th.accent())
        .title(Span::styled(" Filter ", th.accent()));
    let inner = block.inner(rect);
    f.render_widget(block, rect);
    let label = |i: usize, text: &str| {
        Span::styled(
            format!("{text:<7}"),
            if p.field == i {
                th.accent().add_modifier(Modifier::BOLD)
            } else {
                th.dim()
            },
        )
    };
    let mut lines: Vec<Line> = Vec::new();
    // Level.
    let mut lv = vec![label(0, "level")];
    let cur = p.opts.level;
    lv.push(Span::styled(
        "any ",
        if cur.is_none() {
            th.accent().add_modifier(Modifier::REVERSED)
        } else {
            th.dim()
        },
    ));
    for l in &Level::ALL[..6] {
        lv.push(Span::styled(
            format!(" {l} "),
            if cur == Some(*l) {
                level_style(th, *l).add_modifier(Modifier::REVERSED)
            } else {
                level_style(th, *l)
            },
        ));
    }
    lines.push(Line::from(lv));
    // Apps.
    let mut ap = vec![label(1, "app")];
    for a in &p.opts.apps {
        ap.push(Span::styled(format!("[{a}] "), th.accent()));
    }
    ap.push(Span::raw(p.app_input.clone()));
    if p.field == 1 {
        ap.push(Span::styled("▏", th.accent()));
    }
    lines.push(Line::from(ap));
    // Suggestions.
    let sugg = if p.field == 1 {
        fuzzy_apps(&view.catalog, &p.app_input)
    } else {
        Vec::new()
    };
    let sel = p.app_sel.min(sugg.len().saturating_sub(1));
    // Suggestions give up their rows when the popup is short.
    let sugg_rows = usize::from(inner.height).saturating_sub(5).min(5);
    for (i, (label_text, pkg)) in sugg.iter().take(sugg_rows).enumerate() {
        let style = if i == sel {
            th.selected()
        } else {
            Sty::default()
        };
        lines.push(Line::from(vec![
            Span::styled(if i == sel { "  ▸ " } else { "    " }, th.accent()),
            Span::styled(pkg.clone(), style),
            Span::styled(format!("  {label_text}"), th.dim()),
        ]));
    }
    while lines.len() < 2 + sugg_rows {
        lines.push(Line::raw(""));
    }
    let field = |i: usize, name: &str, v: &str| {
        let mut s = vec![label(i, name), Span::raw(v.to_owned())];
        if p.field == i {
            s.push(Span::styled("▏", th.accent()));
        }
        Line::from(s)
    };
    lines.push(field(2, "tag", &p.opts.tag));
    lines.push(field(3, "since", &p.opts.since));
    lines.push(Line::styled(
        "  tag: glob, comma separated · since: 10m, 1h, today, 12:30",
        th.dim(),
    ));
    f.render_widget(Paragraph::new(lines), inner);
}

#[cfg(test)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use super::*;
    use crate::logcat::model::Stamp;
    use crate::style::Style;

    fn entry(seq: u64, level: Level, tag: &str, msg: &str) -> Entry {
        Entry {
            seq,
            ts: Stamp {
                year: 2026,
                month: 12,
                day: 16,
                hour: 12,
                min: 0,
                sec: seq as u8,
                ms: 5,
            },
            pid: 10,
            tid: 10,
            uid: None,
            level,
            tag: tag.into(),
            msg: msg.into(),
            pkg: Some("com.x".into()),
            crash: false,
        }
    }

    fn view_with(entries: Vec<Entry>) -> LogView {
        let mut v = LogView::new();
        v.status = "streaming".into();
        v.entries = entries.into();
        v
    }

    fn render(v: &mut LogView, st: Style) -> (String, Terminal<TestBackend>) {
        let mut t = Terminal::new(TestBackend::new(90, 16)).unwrap();
        let th = Theme { st };
        t.draw(|f| draw(f, &th, v, f.area())).unwrap();
        let buf = t.backend().buffer();
        let text = buf
            .content()
            .chunks(90)
            .map(|r| {
                r.iter()
                    .map(|c| c.symbol())
                    .collect::<String>()
                    .trim_end()
                    .to_owned()
            })
            .collect::<Vec<_>>()
            .join("\n");
        (text, t)
    }

    fn row_text(l: &Line) -> String {
        l.spans.iter().map(|s| s.content.as_ref()).collect()
    }

    #[test]
    fn columns_drop_progressively_and_messages_wrap() {
        let th = Theme { st: Style::plain() };
        let e = entry(1, Level::I, "SomeVeryLongTagName", &"word ".repeat(20));
        let wide = entry_rows(&th, &e, None, 120);
        assert!(row_text(&wide[0]).starts_with("12:00:01.005 I com.x/SomeVeryLongTagName: "));
        let mid = entry_rows(&th, &e, None, 70);
        let t = row_text(&mid[0]);
        assert!(t.starts_with("12:00:01.005 I SomeVeryLongTag"), "{t}");
        assert!(!t.contains("com.x"), "{t}");
        let small = entry_rows(&th, &e, None, 52);
        assert!(
            row_text(&small[0]).starts_with("12:00:01 I "),
            "{:?}",
            small[0]
        );
        let narrow = entry_rows(&th, &e, None, 40);
        let t = row_text(&narrow[0]);
        assert!(t.starts_with("I SomeVeryL…: "), "{t}");
        let tiny = entry_rows(&th, &e, None, 28);
        assert!(row_text(&tiny[0]).starts_with("I word"), "{:?}", tiny[0]);
        // Long messages wrap, later rows hang by four, no row exceeds the width.
        for w in [28usize, 40, 52, 70, 120] {
            let rows = entry_rows(&th, &e, None, w);
            assert!(rows.len() > 1 || w >= 120, "{w}");
            for r in &rows {
                assert!(row_text(r).chars().count() <= w, "{w}: {r:?}");
            }
            assert!(
                row_text(&rows[rows.len() - 1]).starts_with(if rows.len() > 1 {
                    "    "
                } else {
                    "1"
                })
            );
        }
    }

    fn key(c: KeyCode) -> KeyEvent {
        KeyEvent::new(c, KeyModifiers::NONE)
    }

    #[test]
    fn renders_colored_lines_header_and_hints() {
        let mut v = view_with(vec![
            entry(1, Level::I, "Boot", "started"),
            entry(
                2,
                Level::E,
                "AndroidRuntime",
                "FATAL EXCEPTION: main\nat x.y(Z.java:1)",
            ),
        ]);
        let (out, t) = render(
            &mut v,
            Style {
                color: true,
                icons: false,
            },
        );
        for want in [
            "streaming",
            "2 lines",
            "12:00:01.005 I com.x/Boot: started",
            "E com.x/AndroidRuntime: FATAL EXCEPTION: main",
            "    at x.y(Z.java:1)",
            "/ search · f filter · p pause · c clear view · C clear device",
        ] {
            assert!(out.contains(want), "missing {want:?}\n{out}");
        }
        let fg: Vec<Color> = t
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.fg)
            .collect();
        assert!(
            fg.contains(&Color::Green) && fg.contains(&Color::Red),
            "level colors"
        );
    }

    #[test]
    fn plain_style_uses_no_colors() {
        let mut v = view_with(vec![entry(1, Level::W, "T", "m")]);
        let (_, t) = render(&mut v, Style::plain());
        assert!(
            t.backend()
                .buffer()
                .content()
                .iter()
                .all(|c| c.fg == Color::Reset)
        );
    }

    #[test]
    fn search_filters_and_highlights() {
        let mut v = view_with(vec![
            entry(1, Level::I, "A", "hello world"),
            entry(2, Level::I, "B", "nothing"),
        ]);
        v.key(key(KeyCode::Char('/')));
        assert!(v.searching);
        for c in "WORLD".chars() {
            v.key(key(KeyCode::Char(c)));
        }
        assert_eq!(v.visible(), [0]);
        let (out, t) = render(
            &mut v,
            Style {
                color: true,
                icons: false,
            },
        );
        assert!(
            out.contains("hello world") && !out.contains("nothing"),
            "{out}"
        );
        assert!(out.contains("/ WORLD▏"), "{out}");
        let hl = t
            .backend()
            .buffer()
            .content()
            .iter()
            .filter(|c| c.modifier.contains(Modifier::UNDERLINED))
            .count();
        assert_eq!(hl, 5, "the match is underlined");
        v.key(key(KeyCode::Enter));
        assert!(!v.searching);
        // Esc clears the search first, then goes back.
        assert_eq!(v.key(key(KeyCode::Esc)), LogAction::None);
        assert!(v.search.is_empty());
        assert_eq!(v.key(key(KeyCode::Esc)), LogAction::Back);
        // A regex.
        v.set_search("/w\\w+d/");
        assert_eq!(v.visible(), [0]);
    }

    #[test]
    fn pause_freezes_the_view_but_keeps_buffering() {
        let mut v = view_with(vec![entry(1, Level::I, "A", "one")]);
        v.key(key(KeyCode::Char('p')));
        v.entries.push_back(entry(2, Level::I, "A", "two"));
        assert_eq!(v.visible(), [0]);
        v.key(key(KeyCode::Char('p')));
        assert_eq!(v.visible(), [0, 1]);
    }

    #[test]
    fn scrolling_follow_and_clear() {
        let mut v = view_with(
            (1..=40)
                .map(|i| entry(i, Level::I, "A", &format!("m{i}")))
                .collect(),
        );
        assert!(v.follow);
        v.page = 10;
        v.key(key(KeyCode::PageUp));
        assert_eq!((v.scroll, v.follow), (5, false));
        v.key(key(KeyCode::Home));
        assert_eq!(v.scroll, 39);
        v.key(key(KeyCode::End));
        assert_eq!((v.scroll, v.follow), (0, true));
        v.key(key(KeyCode::Char('c')));
        assert!(v.entries.is_empty());
    }

    #[test]
    fn clearing_the_device_asks_first() {
        let mut v = view_with(vec![]);
        assert_eq!(v.key(key(KeyCode::Char('C'))), LogAction::None);
        assert!(v.confirm_clear);
        let (out, _) = render(&mut v, Style::plain());
        assert!(out.contains("y clear the device's log buffers"), "{out}");
        assert_eq!(v.key(key(KeyCode::Char('n'))), LogAction::None);
        assert!(!v.confirm_clear);
        v.key(key(KeyCode::Char('C')));
        assert_eq!(v.key(key(KeyCode::Char('y'))), LogAction::ClearDevice);
    }

    fn catalog() -> Vec<(String, String)> {
        vec![
            ("Firefox".into(), "org.mozilla.firefox".into()),
            ("Settings".into(), "com.android.settings".into()),
            ("Signal".into(), "org.thoughtcrime.securesms".into()),
        ]
    }

    #[test]
    fn fuzzy_search_over_labels_and_packages() {
        let c = catalog();
        let pk = |q: &str| {
            fuzzy_apps(&c, q)
                .iter()
                .map(|a| a.1.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(pk("fire"), ["org.mozilla.firefox"]);
        assert_eq!(pk("settings"), ["com.android.settings"]);
        assert_eq!(
            pk("sgnl"),
            ["org.thoughtcrime.securesms"],
            "letters in order"
        );
        assert_eq!(pk("").len(), 3);
        assert!(pk("zzz").is_empty());
    }

    #[test]
    fn the_filter_popup_edits_and_applies() {
        let mut v = view_with(vec![]);
        v.catalog = catalog();
        v.key(key(KeyCode::Char('f')));
        assert!(v.popup.is_some());
        // Level: W.
        v.key(key(KeyCode::Char('w')));
        // App: fuzzy "fire", pick with enter.
        v.key(key(KeyCode::Tab));
        for c in "fire".chars() {
            v.key(key(KeyCode::Char(c)));
        }
        let (out, _) = render(&mut v, Style::plain());
        assert!(
            out.contains("org.mozilla.firefox") && out.contains("Firefox"),
            "{out}"
        );
        v.key(key(KeyCode::Enter));
        // Tag and since.
        v.key(key(KeyCode::Tab));
        for c in "Act*".chars() {
            v.key(key(KeyCode::Char(c)));
        }
        v.key(key(KeyCode::Tab));
        for c in "10m".chars() {
            v.key(key(KeyCode::Char(c)));
        }
        assert_eq!(v.key(key(KeyCode::Enter)), LogAction::Restart);
        assert!(v.popup.is_none());
        assert_eq!(v.opts.level, Some(Level::W));
        assert_eq!(v.opts.apps, ["org.mozilla.firefox"]);
        let q = v.opts.to_query();
        assert_eq!(q.app.as_deref(), Some("org.mozilla.firefox"));
        assert_eq!(q.level.as_deref(), Some("W"));
        assert_eq!(q.tag.as_deref(), Some("Act*"));
        assert_eq!(q.since.as_deref(), Some("10m"));
        // Reopen and cancel: nothing changes.
        v.key(key(KeyCode::Char('f')));
        v.key(key(KeyCode::Char('e')));
        v.key(key(KeyCode::Esc));
        assert_eq!(v.opts.level, Some(Level::W));
        // Applying without changes does not restart.
        v.key(key(KeyCode::Char('f')));
        assert_eq!(v.key(key(KeyCode::Enter)), LogAction::None);
    }

    #[test]
    fn pump_takes_batches_and_markers() {
        let mut v = LogView::new();
        let (tx, rx) = mpsc::channel(8);
        let task = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let handle = task.spawn(async {});
        v.attach(rx, handle);
        tx.try_send(Item::Entries(vec![entry(1, Level::I, "A", "x")]))
            .unwrap();
        tx.try_send(Item::Dropped(3)).unwrap();
        tx.try_send(Item::End).unwrap();
        assert!(v.pump());
        assert_eq!(
            (v.entries.len(), v.dropped, v.status.as_str()),
            (1, 3, "ended")
        );
        drop(tx);
    }
}
