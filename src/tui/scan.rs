//! The TUI's network scan view (`n`): the hosts to scan from, their results and
//! the actions on a result. The view is pure state; `mod.rs` runs the requests.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Color, Modifier};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Padding, Paragraph};

use super::view::{Level, Notice, Theme, centered, hints, spinner, split_line};
use crate::render::{ago, scan_state_look, scan_status_text};
use crate::scan::api::{HostView, Overview};
use crate::scan::scanner::Progress;
use crate::scan::store::{Row, Status};
use crate::style::{Glyph, Paint};

/// What a key asks the event loop to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Act {
    None,
    /// Leave the scan view.
    Close,
    Reload,
    /// Scan from the selected host.
    Scan,
    Connect,
    /// Hide the selected result (`true`: bring it back).
    Dismiss(bool),
    /// Put the `devices.<id>.connect` snippet of the selected result in the clipboard.
    Copy,
    /// Pair with the selected result using this code.
    Pair(String),
}

#[derive(Debug, Clone, Default)]
pub struct PairInput {
    pub target: String,
    pub code: String,
}

#[derive(Debug, Default)]
pub struct ScanView {
    pub overview: Option<Overview>,
    pub error: Option<String>,
    /// The host's position in the overview.
    pub host: usize,
    /// Position among the visible results.
    pub selected: usize,
    pub show_dismissed: bool,
    /// Set while a scan runs.
    pub progress: Option<Progress>,
    /// The pairing code being typed.
    pub pair: Option<PairInput>,
    pub tick: usize,
}

impl ScanView {
    pub fn host_view(&self) -> Option<&HostView> {
        self.overview.as_ref().and_then(|o| o.hosts.get(self.host))
    }

    /// The results on show: dismissed ones only when asked for.
    pub fn visible(&self) -> Vec<&Row> {
        self.host_view().map_or_else(Vec::new, |h| {
            h.results
                .iter()
                .filter(|r| self.show_dismissed || r.status != Status::Dismissed)
                .collect()
        })
    }

    pub fn row(&self) -> Option<&Row> {
        self.visible().get(self.selected).copied()
    }

    /// The host name to send requests with: `None` for the hub's own host.
    pub fn host_arg(&self) -> Option<String> {
        self.host_view()
            .filter(|h| !h.local)
            .map(|h| h.host.clone())
    }

    pub fn scanning(&self) -> bool {
        self.progress.is_some()
    }

    pub fn clamp(&mut self) {
        let n = self.visible().len();
        self.selected = self.selected.min(n.saturating_sub(1));
    }

    /// Take a fresh overview, staying on the same host and result when they are still there.
    pub fn set_overview(&mut self, overview: Overview) {
        let host = self.host_view().map(|h| h.host.clone());
        let target = self.row().map(|r| r.entry.found.target());
        self.overview = Some(overview);
        self.error = None;
        if let Some(i) = host.and_then(|h| {
            self.overview
                .as_ref()
                .and_then(|o| o.hosts.iter().position(|x| x.host == h))
        }) {
            self.host = i;
        }
        self.host = self.host.min(
            self.overview
                .as_ref()
                .map_or(0, |o| o.hosts.len().saturating_sub(1)),
        );
        if let Some(i) = target.and_then(|t| {
            self.visible()
                .iter()
                .position(|r| r.entry.found.target() == t)
        }) {
            self.selected = i;
        }
        self.clamp();
    }

    fn move_host(&mut self, step: isize) {
        let n = self.overview.as_ref().map_or(0, |o| o.hosts.len());
        if n > 0 {
            self.host = (self.host as isize + step).rem_euclid(n as isize) as usize;
            self.selected = 0;
        }
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> Act {
        if let Some(input) = self.pair.as_mut() {
            match key.code {
                KeyCode::Esc => self.pair = None,
                KeyCode::Enter => {
                    let code = input.code.trim().to_owned();
                    self.pair = None;
                    if !code.is_empty() {
                        return Act::Pair(code);
                    }
                }
                KeyCode::Backspace => {
                    input.code.pop();
                }
                KeyCode::Char(c) if c.is_ascii_alphanumeric() && input.code.len() < 12 => {
                    input.code.push(c);
                }
                _ => {}
            }
            return Act::None;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            return Act::Close;
        }
        let n = self.visible().len();
        match key.code {
            KeyCode::Esc | KeyCode::Char('q' | 'n') => Act::Close,
            KeyCode::Down | KeyCode::Char('j') => {
                if n > 0 {
                    self.selected = (self.selected + 1) % n;
                }
                Act::None
            }
            KeyCode::Up | KeyCode::Char('k') => {
                if n > 0 {
                    self.selected = (self.selected + n - 1) % n;
                }
                Act::None
            }
            KeyCode::Right | KeyCode::Char('l') | KeyCode::Tab => {
                self.move_host(1);
                Act::None
            }
            KeyCode::Left | KeyCode::Char('h') | KeyCode::BackTab => {
                self.move_host(-1);
                Act::None
            }
            KeyCode::Enter | KeyCode::Char('s') => Act::Scan,
            KeyCode::Char('r') => Act::Reload,
            KeyCode::Char('a') => {
                self.show_dismissed = !self.show_dismissed;
                self.clamp();
                Act::None
            }
            KeyCode::Char('c') if self.row().is_some_and(|r| r.entry.found.can_connect()) => {
                Act::Connect
            }
            KeyCode::Char('p') => {
                if let Some(row) = self.row() {
                    self.pair = Some(PairInput {
                        target: row.entry.found.target(),
                        code: String::new(),
                    });
                }
                Act::None
            }
            KeyCode::Char('d') if self.row().is_some_and(|r| r.status != Status::Dismissed) => {
                Act::Dismiss(false)
            }
            KeyCode::Char('u') if self.row().is_some_and(|r| r.status == Status::Dismissed) => {
                Act::Dismiss(true)
            }
            KeyCode::Char('y') if self.row().is_some() => Act::Copy,
            _ => Act::None,
        }
    }
}

fn paint_color(p: Paint) -> Color {
    match p {
        Paint::Green => Color::Green,
        Paint::Yellow => Color::Yellow,
        Paint::Red => Color::Red,
        Paint::Blue => Color::Blue,
        _ => Color::Cyan,
    }
}

fn fit(text: &str, width: usize) -> String {
    let n = text.chars().count();
    if n > width {
        let mut s: String = text.chars().take(width.saturating_sub(1)).collect();
        s.push('…');
        s
    } else {
        format!("{text}{}", " ".repeat(width - n))
    }
}

/// One result's line.
fn row_line<'a>(th: &Theme, row: &Row, selected: bool, w: usize) -> Line<'a> {
    let f = &row.entry.found;
    let marker = match (selected, th.st.icons) {
        (true, true) => "▌",
        (true, false) => ">",
        (false, _) => " ",
    };
    let (paint, glyph) = scan_state_look(f.state);
    let mut sources: Vec<&str> = f.sources.iter().map(|s| s.label()).collect();
    sources.dedup();
    let status_style = match row.status {
        Status::New => th.color(Color::Green).add_modifier(Modifier::BOLD),
        Status::Known => th.color(Color::Cyan),
        Status::Dismissed => th.dim(),
    };
    let status_glyph = match row.status {
        Status::New => Glyph::New,
        Status::Known => Glyph::Known,
        Status::Dismissed => Glyph::Hidden,
    };
    let device_w = w
        .saturating_sub(2 + 24 + 16 + 22 + 3 * 2 + 14)
        .clamp(12, 28);
    let spans = vec![
        Span::styled(marker, th.accent()),
        Span::raw(" "),
        Span::styled(fit(&f.target(), 21), th.bold()),
        Span::raw("  "),
        Span::raw(fit(&f.title(), device_w)),
        Span::raw("  "),
        Span::styled(fit(&sources.join("+"), 12), th.dim()),
        Span::raw("  "),
        Span::styled(
            fit(&th.st.with_icon(glyph, f.state.label()), 21),
            th.color(paint_color(paint)),
        ),
        Span::raw("  "),
        Span::styled(
            th.st.with_icon(status_glyph, &scan_status_text(row)),
            status_style,
        ),
    ];
    let line = Line::from(spans);
    if selected {
        line.style(th.selected())
    } else {
        line
    }
}

/// Draw the scan view over the whole screen.
pub fn draw(f: &mut Frame<'_>, v: &ScanView, notice: Option<&Notice>, th: &Theme) {
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(th.dim())
        .padding(Padding::new(2, 2, 1, 0));
    let inner = block.inner(f.area());
    f.render_widget(block, f.area());
    let [head, status, _, body, foot] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(2),
    ])
    .areas(inner);
    let w = inner.width as usize;

    // Header: the title, and the hosts to scan from (the selected one marked).
    let left = vec![Span::styled(
        th.st.with_icon(Glyph::Scan, "network scan"),
        th.accent().add_modifier(Modifier::BOLD),
    )];
    let mut right: Vec<Span> = Vec::new();
    if let Some(o) = &v.overview {
        for (i, h) in o.hosts.iter().enumerate() {
            if i > 0 {
                right.push(Span::styled(" │ ", th.dim()));
            }
            let mut label = h.host.clone();
            if h.results.iter().any(|r| r.status == Status::New) {
                label.push_str(" ★");
            }
            if !h.online {
                label.push_str(" (offline)");
            }
            let style = if i == v.host {
                th.accent()
                    .add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
            } else if h.online {
                th.dim()
            } else {
                th.dim().add_modifier(Modifier::CROSSED_OUT)
            };
            right.push(Span::styled(label, style));
        }
    }
    f.render_widget(Paragraph::new(Line::from(split_line(left, right, w))), head);

    // Status: progress, or when the host was scanned.
    let status_line = if let Some(p) = &v.progress {
        let what = match p.phase.as_str() {
            "remote" => "waiting for the node".to_owned(),
            "mdns" => "browsing mDNS".to_owned(),
            _ => format!("probing {}/{}", p.done, p.total),
        };
        Line::styled(
            format!("{} {what} · {} found", spinner(th, v.tick), p.found),
            th.accent(),
        )
    } else if let Some(h) = v.host_view() {
        let when = h.scanned_at.map_or("never scanned".to_owned(), |t| {
            format!("scanned {}", ago(crate::scan::service::unix_now(), t))
        });
        let new = h.results.iter().filter(|r| r.status == Status::New).count();
        Line::styled(
            format!("{when} · {} results · {new} new", h.results.len()),
            th.dim(),
        )
    } else {
        Line::raw("")
    };
    f.render_widget(Paragraph::new(status_line), status);

    // Body.
    if let Some(err) = &v.error {
        let lines = vec![
            Line::styled(
                "Cannot load the scan results",
                th.color(Color::Red).add_modifier(Modifier::BOLD),
            ),
            Line::styled(err.as_str(), th.dim()),
        ];
        f.render_widget(centered(lines, body), body);
    } else if v.overview.is_none() {
        f.render_widget(
            centered(
                vec![Line::styled(
                    format!("{} loading", spinner(th, v.tick)),
                    th.dim(),
                )],
                body,
            ),
            body,
        );
    } else if v.overview.as_ref().is_some_and(|o| !o.enabled) {
        let lines = vec![
            Line::styled("Scanning is disabled", th.bold()),
            Line::styled(
                "Set scan.enable = true in the hub's configuration.",
                th.dim(),
            ),
        ];
        f.render_widget(centered(lines, body), body);
    } else {
        let rows = v.visible();
        if rows.is_empty() {
            let lines = vec![
                Line::styled("No ADB devices found", th.bold()),
                Line::styled("⏎ scans from the selected host.", th.dim()),
            ];
            f.render_widget(centered(lines, body), body);
        } else {
            let header = Line::styled(
                format!(
                    "  {}  {}  {}  {}  STATUS",
                    fit("TARGET", 21),
                    fit(
                        "DEVICE",
                        w.saturating_sub(2 + 24 + 16 + 22 + 3 * 2 + 14)
                            .clamp(12, 28)
                    ),
                    fit("SOURCE", 12),
                    fit("STATE", 21)
                ),
                th.dim().add_modifier(Modifier::BOLD),
            );
            let mut lines = vec![header];
            let capacity = (body.height as usize).saturating_sub(1).max(1);
            let offset = (v.selected + 1).saturating_sub(capacity);
            for (i, row) in rows.iter().enumerate().skip(offset).take(capacity) {
                lines.push(row_line(th, row, i == v.selected, w));
            }
            f.render_widget(Paragraph::new(lines), body);
        }
    }

    // Footer: a notice, then the keys (or the pairing code prompt).
    let [note, keys] = Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).areas(foot);
    if let Some(n) = notice {
        let style = match n.level {
            Level::Info => th.accent(),
            Level::Ok => th.color(Color::Green),
            Level::Err => th.color(Color::Red),
        };
        f.render_widget(Paragraph::new(Line::styled(n.text.as_str(), style)), note);
    }
    let line = if let Some(p) = &v.pair {
        Line::from(vec![
            Span::styled(format!("Pairing code for {}: ", p.target), th.accent()),
            Span::raw(p.code.clone()),
            Span::styled("▏", th.accent()),
            Span::styled("  ⏎ pair · esc cancel", th.dim()),
        ])
    } else {
        hints(
            th,
            &[
                ("↑↓", "navigate"),
                ("←→", "host"),
                ("⏎", "scan"),
                ("c", "connect"),
                ("p", "pair"),
                ("d", "dismiss"),
                ("u", "restore"),
                ("a", "dismissed"),
                ("y", "nix snippet"),
                ("r", "reload"),
                ("esc", "back"),
            ],
        )
    };
    f.render_widget(Paragraph::new(line), keys);
}

#[cfg(test)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use super::*;
    use crate::render::tests::scan_row;
    use crate::scan::model::ScanState;
    use crate::style::Style;

    fn key(c: KeyCode) -> KeyEvent {
        KeyEvent::new(c, KeyModifiers::NONE)
    }

    fn overview() -> Overview {
        let host = |name: &str, local, online, rows| HostView {
            host: name.into(),
            local,
            online,
            scanned_at: Some(crate::scan::service::unix_now()),
            scanning: false,
            results: rows,
        };
        Overview {
            enabled: true,
            hosts: vec![
                host(
                    "fnuc",
                    true,
                    true,
                    vec![
                        scan_row("10.0.0.2", ScanState::Connectable, Status::New, None),
                        scan_row(
                            "10.0.0.3",
                            ScanState::NeedsPairing,
                            Status::Known,
                            Some("zf10"),
                        ),
                        scan_row(
                            "10.0.0.4",
                            ScanState::NeedsAuthorization,
                            Status::Dismissed,
                            None,
                        ),
                    ],
                ),
                host("gk4", false, false, vec![]),
            ],
            new: 1,
        }
    }

    fn view() -> ScanView {
        let mut v = ScanView::default();
        v.set_overview(overview());
        v
    }

    fn render(v: &ScanView, st: Style) -> String {
        let mut terminal = Terminal::new(TestBackend::new(140, 20)).unwrap();
        let notice = Notice {
            level: Level::Ok,
            text: "connected".into(),
        };
        terminal
            .draw(|f| draw(f, v, Some(&notice), &Theme { st }))
            .unwrap();
        let buf = terminal.backend().buffer();
        buf.content()
            .chunks(buf.area.width as usize)
            .map(|r| {
                r.iter()
                    .map(|c| c.symbol())
                    .collect::<String>()
                    .trim_end()
                    .to_owned()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn dismissed_results_are_hidden_until_asked_for() {
        let mut v = view();
        assert_eq!(v.visible().len(), 2);
        v.handle_key(key(KeyCode::Char('a')));
        assert_eq!(v.visible().len(), 3);
        v.handle_key(key(KeyCode::Char('a')));
        assert_eq!(v.visible().len(), 2);
    }

    #[test]
    fn keys_pick_hosts_and_actions() {
        let mut v = view();
        // The first result is new and connectable.
        assert_eq!(v.handle_key(key(KeyCode::Char('c'))), Act::Connect);
        assert_eq!(v.handle_key(key(KeyCode::Char('d'))), Act::Dismiss(false));
        assert_eq!(v.handle_key(key(KeyCode::Char('y'))), Act::Copy);
        assert_eq!(v.handle_key(key(KeyCode::Enter)), Act::Scan);
        assert_eq!(v.host_arg(), None);
        // The second one needs pairing: no connect.
        v.handle_key(key(KeyCode::Down));
        assert_eq!(v.handle_key(key(KeyCode::Char('c'))), Act::None);
        // Hosts.
        v.handle_key(key(KeyCode::Right));
        assert_eq!(v.host_arg().as_deref(), Some("gk4"));
        assert_eq!(v.handle_key(key(KeyCode::Char('y'))), Act::None);
        v.handle_key(key(KeyCode::Left));
        assert_eq!(v.host_arg(), None);
        assert_eq!(v.handle_key(key(KeyCode::Esc)), Act::Close);
        assert_eq!(v.handle_key(key(KeyCode::Char('n'))), Act::Close);
    }

    #[test]
    fn restoring_needs_a_dismissed_result() {
        let mut v = view();
        v.show_dismissed = true;
        v.selected = 2;
        assert_eq!(v.handle_key(key(KeyCode::Char('u'))), Act::Dismiss(true));
        assert_eq!(v.handle_key(key(KeyCode::Char('d'))), Act::None);
    }

    #[test]
    fn pairing_asks_for_the_code() {
        let mut v = view();
        v.handle_key(key(KeyCode::Down));
        assert_eq!(v.handle_key(key(KeyCode::Char('p'))), Act::None);
        assert_eq!(v.pair.as_ref().unwrap().target, "10.0.0.3:5555");
        for c in "12x45".chars() {
            v.handle_key(key(KeyCode::Char(c)));
        }
        v.handle_key(key(KeyCode::Backspace));
        assert_eq!(v.handle_key(key(KeyCode::Enter)), Act::Pair("12x4".into()));
        assert!(v.pair.is_none());
        v.handle_key(key(KeyCode::Char('p')));
        assert_eq!(v.handle_key(key(KeyCode::Esc)), Act::None);
        assert!(v.pair.is_none());
    }

    #[test]
    fn a_new_overview_keeps_host_and_selection() {
        let mut v = view();
        v.handle_key(key(KeyCode::Down));
        v.set_overview(overview());
        assert_eq!(v.row().unwrap().entry.found.ip, "10.0.0.3");
    }

    #[test]
    fn renders_hosts_rows_and_keys() {
        let mut v = view();
        let out = render(&v, Style::plain());
        for want in [
            "network scan",
            "fnuc ★",
            "gk4 (offline)",
            "10.0.0.2:5555",
            "Pixel 4a",
            "connectable",
            "needs pairing",
            "known: zf10",
            "1 new",
            "connected",
            "navigate",
            "dismiss",
            "nix snippet",
        ] {
            assert!(out.contains(want), "missing {want:?}\n{out}");
        }
        assert!(!out.contains("10.0.0.4"), "dismissed is hidden\n{out}");
        v.progress = Some(Progress {
            phase: "probe".into(),
            done: 64,
            total: 1022,
            found: 1,
        });
        assert!(render(&v, Style::plain()).contains("probing 64/1022"));
        v.progress = None;
        v.pair = Some(PairInput {
            target: "10.0.0.3:5555".into(),
            code: "12".into(),
        });
        assert!(render(&v, Style::plain()).contains("Pairing code for 10.0.0.3:5555: 12"));
        let icons = render(
            &view(),
            Style {
                color: true,
                icons: true,
            },
        );
        assert!(icons.contains(Glyph::New.icon()) && icons.contains(Glyph::Known.icon()));
    }

    #[test]
    fn empty_and_disabled_states_say_so() {
        let mut v = view();
        v.host = 1;
        assert!(render(&v, Style::plain()).contains("No ADB devices found"));
        let mut o = overview();
        o.enabled = false;
        v.set_overview(o);
        assert!(render(&v, Style::plain()).contains("Scanning is disabled"));
        v.overview = None;
        v.error = Some("boom".into());
        assert!(render(&v, Style::plain()).contains("boom"));
    }
}
