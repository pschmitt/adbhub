//! The TUI's add-device view (`n`): the hosts to scan from, their results, the
//! actions on a result and manual connect / pair entry. The view is pure state;
//! `mod.rs` runs the requests.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Color, Modifier};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::layout;
use super::view::{Level, Notice, Theme, centered, spinner, split_line};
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
    /// Join a phone with the helper app.
    Join,
    /// Scan from the selected host.
    Scan,
    Connect,
    /// Hide the selected result (`true`: bring it back).
    Dismiss(bool),
    /// Put the `devices.<id>.connect` snippet of the selected result in the clipboard.
    Copy,
    /// `adb connect` a typed host:port.
    ConnectTarget(String),
    /// Pair with a host:port using a code.
    Pair {
        target: String,
        code: String,
    },
}

/// Which field of the manual entry takes the keys.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Field {
    #[default]
    Target,
    Code,
}

/// Manual entry: a host:port to connect to, or (with a code) to pair with.
#[derive(Debug, Clone, Default)]
pub struct ManualInput {
    pub target: String,
    pub code: String,
    pub field: Field,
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
    /// Also list the results of devices that are connected already (hidden by default).
    pub show_connected: bool,
    /// The legend of the states is open.
    pub help: bool,
    /// Set while a scan runs.
    pub progress: Option<Progress>,
    /// The manual connect / pair entry being typed.
    pub manual: Option<ManualInput>,
    pub tick: usize,
}

impl ManualInput {
    fn field_mut(&mut self) -> &mut String {
        match self.field {
            Field::Target => &mut self.target,
            Field::Code => &mut self.code,
        }
    }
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
                .filter(|r| self.show_connected || !r.connected)
                .collect()
        })
    }

    /// How many results the connected filter hides (dismissed ones do not count).
    pub fn hidden_connected(&self) -> usize {
        if self.show_connected {
            return 0;
        }
        self.host_view().map_or(0, |h| {
            h.results
                .iter()
                .filter(|r| r.connected && (self.show_dismissed || r.status != Status::Dismissed))
                .count()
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
        if let Some(input) = self.manual.as_mut() {
            match key.code {
                KeyCode::Esc => self.manual = None,
                KeyCode::Tab | KeyCode::BackTab | KeyCode::Up | KeyCode::Down => {
                    input.field = match input.field {
                        Field::Target => Field::Code,
                        Field::Code => Field::Target,
                    };
                }
                KeyCode::Enter => {
                    let target = input.target.trim().to_owned();
                    let code = input.code.trim().to_owned();
                    if target.is_empty() {
                        input.field = Field::Target;
                    } else if code.is_empty() && input.field == Field::Code {
                        // Nothing typed to pair with yet.
                    } else {
                        self.manual = None;
                        return if code.is_empty() {
                            Act::ConnectTarget(target)
                        } else {
                            Act::Pair { target, code }
                        };
                    }
                }
                KeyCode::Backspace => {
                    input.field_mut().pop();
                }
                KeyCode::Char(c) => {
                    let ok = match input.field {
                        Field::Target => !c.is_whitespace() && !c.is_control(),
                        Field::Code => c.is_ascii_alphanumeric(),
                    };
                    let max = if input.field == Field::Target { 64 } else { 12 };
                    if ok && input.field_mut().len() < max {
                        input.field_mut().push(c);
                    }
                }
                _ => {}
            }
            return Act::None;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            return Act::Close;
        }
        if self.help {
            self.help = false;
            return Act::None;
        }
        let n = self.visible().len();
        match key.code {
            KeyCode::Esc | KeyCode::Char('q' | 'n') => Act::Close,
            KeyCode::Char('?') => {
                self.help = true;
                Act::None
            }
            KeyCode::Char('o') => {
                self.show_connected = !self.show_connected;
                self.clamp();
                Act::None
            }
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
            KeyCode::Char('J') => Act::Join,
            KeyCode::Char('a') => {
                self.show_dismissed = !self.show_dismissed;
                self.clamp();
                Act::None
            }
            KeyCode::Char('c') if self.row().is_some_and(|r| r.entry.found.can_connect()) => {
                Act::Connect
            }
            // Pair with the selected result: its address is prefilled, type the code.
            KeyCode::Char('p') => {
                if let Some(row) = self.row() {
                    self.manual = Some(ManualInput {
                        target: row.entry.found.target(),
                        code: String::new(),
                        field: Field::Code,
                    });
                }
                Act::None
            }
            // Type a host:port to connect to, or pair with (Tab, then the code).
            KeyCode::Char('m' | '+') => {
                self.manual = Some(ManualInput::default());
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

/// The name of a result: the known device's label (with its form-factor icon) or the best
/// name the scan could build.
fn named(th: &Theme, row: &Row) -> String {
    if row.device_label.is_some() {
        th.st.with_icon(kind_glyph(row), &row.title())
    } else {
        row.title()
    }
}

/// The identifying details under a result: MAC and vendor, and the reverse-DNS name.
fn detail(f: &crate::scan::model::Found) -> Option<String> {
    let parts: Vec<&str> = [f.mac.as_deref(), f.vendor.as_deref(), f.hostname.as_deref()]
        .into_iter()
        .flatten()
        .collect();
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// The icon of a result's device: its form factor when it is a known device.
fn kind_glyph(row: &Row) -> Glyph {
    match row.device_kind.as_deref() {
        Some("tablet") => Glyph::Tablet,
        Some("tv") => Glyph::Tv,
        _ => Glyph::Phone,
    }
}

/// How many lines a result takes.
fn row_height(row: &Row, w: usize) -> usize {
    match columns(w) {
        Columns::Stacked => 2,
        _ if detail(&row.entry.found).is_some() => 2,
        _ => 1,
    }
}

/// One result's line.
fn row_lines<'a>(th: &Theme, row: &Row, selected: bool, w: usize) -> Vec<Line<'a>> {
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
    let state = Span::styled(
        th.st.with_icon(glyph, f.state.label()),
        th.color(paint_color(paint)),
    );
    let status = Span::styled(
        th.st.with_icon(status_glyph, &scan_status_text(row)),
        status_style,
    );
    let lines = match columns(w) {
        Columns::Full => {
            let device_w = w
                .saturating_sub(2 + 24 + 16 + 22 + 3 * 2 + 14)
                .clamp(12, 28);
            vec![Line::from(vec![
                Span::styled(marker, th.accent()),
                Span::raw(" "),
                Span::styled(fit(&f.target(), 21), th.bold()),
                Span::raw("  "),
                Span::raw(fit(&named(th, row), device_w)),
                Span::raw("  "),
                Span::styled(fit(&sources.join("+"), 12), th.dim()),
                Span::raw("  "),
                Span::styled(
                    fit(&th.st.with_icon(glyph, f.state.label()), 21),
                    th.color(paint_color(paint)),
                ),
                Span::raw("  "),
                status,
            ])]
        }
        Columns::Medium => vec![Line::from(vec![
            Span::styled(marker, th.accent()),
            Span::raw(" "),
            Span::styled(fit(&f.target(), 21), th.bold()),
            Span::raw("  "),
            Span::styled(
                fit(&th.st.with_icon(glyph, f.state.label()), 21),
                th.color(paint_color(paint)),
            ),
            Span::raw("  "),
            status,
        ])],
        Columns::Stacked => {
            let right = layout::text_width(std::slice::from_ref(&status));
            let target = fit(&f.target(), w.saturating_sub(2 + right + 1).clamp(8, 21));
            let mut top = vec![
                Span::styled(marker, th.accent()),
                Span::raw(" "),
                Span::styled(target, th.bold()),
            ];
            top.push(Span::raw(" "));
            top.push(status);
            let mut bottom = vec![Span::raw("  "), state];
            let title = named(th, row);
            if !title.is_empty() {
                bottom.push(Span::styled(format!(" · {title}"), th.dim()));
            }
            if let Some(d) = detail(f) {
                bottom.push(Span::styled(format!(" · {d}"), th.dim()));
            }
            vec![
                Line::from(layout::clip_spans(top, w)),
                Line::from(layout::clip_spans(bottom, w)),
            ]
        }
    };
    let mut lines = lines;
    if columns(w) != Columns::Stacked
        && let Some(d) = detail(f)
    {
        lines.push(Line::from(layout::clip_spans(
            vec![Span::raw("    "), Span::styled(d, th.dim())],
            w,
        )));
    }
    if selected {
        lines.into_iter().map(|l| l.style(th.selected())).collect()
    } else {
        lines
    }
}

/// How much of a result a row shows: every column, the address with state and status,
/// or two lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Columns {
    Full,
    Medium,
    Stacked,
}

fn columns(w: usize) -> Columns {
    match w {
        96.. => Columns::Full,
        60.. => Columns::Medium,
        _ => Columns::Stacked,
    }
}

/// Draw the scan view over the whole screen.
pub fn draw(f: &mut Frame<'_>, v: &ScanView, notice: Option<&Notice>, th: &Theme) {
    let (chrome, inner, foot_h) = layout::frame(f.area(), notice.is_some());
    if chrome {
        f.render_widget(layout::chrome_block().border_style(th.dim()), f.area());
    }
    let [head, status, _, body, foot] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(u16::from(chrome)),
        Constraint::Min(1),
        Constraint::Length(foot_h),
    ])
    .areas(inner);
    let w = inner.width as usize;

    // Header: the title, and the hosts to scan from (the selected one marked). When
    // they do not all fit, only the selected one is shown.
    let left = vec![Span::styled(
        th.st.with_icon(Glyph::Scan, "add device"),
        th.accent().add_modifier(Modifier::BOLD),
    )];
    let mut hosts: Vec<(Vec<Span>, bool)> = Vec::new();
    if let Some(o) = &v.overview {
        for (i, h) in o.hosts.iter().enumerate() {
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
            hosts.push((vec![Span::styled(label, style)], i == v.host));
        }
    }
    let join = |only_selected: bool| -> Vec<Span> {
        let mut right: Vec<Span> = Vec::new();
        for (spans, selected) in &hosts {
            if only_selected && !selected {
                continue;
            }
            if !right.is_empty() {
                right.push(Span::styled(" │ ", th.dim()));
            }
            right.extend(spans.iter().cloned());
        }
        right
    };
    let lw = layout::text_width(&left);
    let mut right = join(false);
    if lw + 2 + layout::text_width(&right) > w {
        right = join(true);
    }
    if lw + 2 + layout::text_width(&right) > w {
        right = Vec::new();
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
        let hidden = v.hidden_connected();
        let hidden = if hidden > 0 {
            format!(" · {hidden} connected hidden")
        } else {
            String::new()
        };
        Line::styled(
            format!("{when} · {} results · {new} new{hidden}", h.results.len()),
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
    } else if v.help {
        let mut lines = vec![Line::styled("States (any key closes)", th.bold())];
        for state in crate::scan::model::ScanState::ALL {
            lines.push(Line::from(vec![
                Span::styled(format!("{:<20}", state.label()), th.bold()),
                Span::styled(state.explain(), th.dim()),
            ]));
        }
        f.render_widget(centered(lines, body), body);
    } else {
        let rows = v.visible();
        if rows.is_empty() {
            let hidden = v.hidden_connected();
            let lines = vec![
                Line::styled("No ADB devices found", th.bold()),
                Line::styled(
                    if hidden > 0 {
                        format!("{hidden} connected hidden (o shows them).")
                    } else {
                        "⏎ scans from the selected host, m connects or pairs by address.".to_owned()
                    },
                    th.dim(),
                ),
            ];
            f.render_widget(centered(lines, body), body);
        } else {
            let mut lines: Vec<Line> = Vec::new();
            if columns(w) == Columns::Full {
                lines.push(Line::styled(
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
                ));
            }
            // Whole results only, from the one that keeps the selection in view.
            let avail = (body.height as usize).saturating_sub(lines.len());
            let mut offset = v.selected.min(rows.len().saturating_sub(1));
            let mut used = rows.get(offset).map_or(0, |r| row_height(r, w));
            while offset > 0 && used + row_height(rows[offset - 1], w) <= avail {
                offset -= 1;
                used += row_height(rows[offset], w);
            }
            let mut left = avail;
            for (i, row) in rows.iter().enumerate().skip(offset) {
                let h = row_height(row, w);
                if h > left && left > 0 && i > offset {
                    break;
                }
                lines.extend(row_lines(th, row, i == v.selected, w));
                left = left.saturating_sub(h);
                if left == 0 {
                    break;
                }
            }
            f.render_widget(Paragraph::new(lines), body);
        }
    }

    // Footer: a notice, then the keys (or the pairing code prompt).
    let (note, keys) = if foot.height >= 2 {
        let [n, k] = Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).areas(foot);
        (Some(n), k)
    } else {
        (None, foot)
    };
    if let (Some(n), Some(note)) = (notice, note) {
        let style = match n.level {
            Level::Info => th.accent(),
            Level::Ok => th.color(Color::Green),
            Level::Err => th.color(Color::Red),
        };
        f.render_widget(Paragraph::new(Line::styled(n.text.as_str(), style)), note);
    }
    let line = if let Some(m) = &v.manual {
        let field = |label: &str, text: &str, active: bool| {
            let mut spans = vec![
                Span::styled(
                    format!("{label}: "),
                    if active { th.accent() } else { th.dim() },
                ),
                Span::raw(text.to_owned()),
            ];
            if active {
                spans.push(Span::styled("▏", th.accent()));
            }
            spans
        };
        let hint = "  ⏎ connect (pair with a code) · tab field · esc cancel";
        let mut spans = if w >= 80 {
            // Both fields on the line.
            let mut spans = field("host:port", &m.target, m.field == Field::Target);
            spans.push(Span::raw("  "));
            spans.extend(field("pairing code", &m.code, m.field == Field::Code));
            spans.push(Span::styled(hint, th.dim()));
            spans
        } else if m.field == Field::Target {
            let mut spans = field("host:port", &m.target, true);
            spans.push(Span::styled("  ⏎ · tab code · esc", th.dim()));
            spans
        } else {
            let mut spans = field("code", &m.code, true);
            spans.push(Span::styled("  ⏎ pair · tab · esc", th.dim()));
            spans
        };
        spans = layout::clip_spans(spans, w);
        Line::from(spans)
    } else {
        layout::hints_fit(
            th,
            &[
                ("↑↓", "navigate", 3),
                ("←→", "host", 3),
                ("⏎", "scan", 1),
                ("c", "connect", 2),
                ("p", "pair", 3),
                ("m", "by address", 2),
                ("J", "join phone", 2),
                ("d", "dismiss", 4),
                ("u", "restore", 5),
                ("a", "dismissed", 7),
                ("o", "connected", 7),
                ("?", "states", 8),
                ("y", "nix snippet", 6),
                ("r", "reload", 7),
                ("esc", "back", 0),
            ],
            w,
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
                        scan_row("10.0.0.2", ScanState::Open, Status::New, None),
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
        render_at(v, st, 140, 20)
    }

    fn render_at(v: &ScanView, st: Style, w: u16, h: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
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
    fn rows_show_mac_vendor_and_the_known_devices_label() {
        let mut v = view();
        let mut o = overview();
        {
            let rows = &mut o.hosts[0].results;
            let f = &mut rows[0].entry.found;
            f.state = ScanState::Authorized;
            f.mac = Some("02:00:5e:00:53:01".into());
            f.vendor = Some("randomized MAC".into());
            f.hostname = Some("streamer.lan".into());
            rows[1].device_label = Some("Living room TV".into());
            rows[1].device_kind = Some("tv".into());
        }
        v.set_overview(o);
        let out = render(&v, Style::plain());
        for want in [
            "authorized",
            "02:00:5e:00:53:01 · randomized MAC · streamer.lan",
            "Living room TV",
        ] {
            assert!(out.contains(want), "missing {want:?}\n{out}");
        }
        // Narrow: the details follow the name on the second line.
        let narrow = render_at(&v, Style::plain(), 45, 30);
        assert!(narrow.contains("02:00:5e:00:53:01"), "{narrow}");
    }

    #[test]
    fn small_screens_stay_usable() {
        let st = Style::plain();
        let v = view();
        for (w, h) in [
            (1, 1),
            (24, 8),
            (40, 20),
            (45, 50),
            (60, 15),
            (80, 24),
            (140, 20),
        ] {
            render_at(&v, st, w, h);
        }
        // A phone: two lines per result, address and state visible, no overflow.
        let out = render_at(&v, st, 40, 20);
        for want in ["add device", "10.0.0.2", "10.0.0.3", "esc back"] {
            assert!(out.contains(want), "missing {want:?}\n{out}");
        }
        assert!(out.lines().all(|l| l.chars().count() <= 40), "{out}");
        assert!(!out.contains("SOURCE"), "{out}");
        // A narrow header shows the selected host only.
        let out = render_at(&v, st, 30, 12);
        assert!(out.contains("fnuc") && !out.contains("gk4"), "{out}");
        // Mid width drops the device and source columns, keeps state.
        let out = render_at(&v, st, 70, 20);
        assert!(out.contains("10.0.0.2") && !out.contains("SOURCE"), "{out}");
        // Typing an address at 40 columns shows the active field.
        let mut v = view();
        v.handle_key(key(KeyCode::Char('m')));
        type_text(&mut v, "10.0.0.9");
        let out = render_at(&v, st, 40, 20);
        assert!(out.contains("host:port: 10.0.0.9▏"), "{out}");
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
    fn connected_devices_are_hidden_by_default_and_toggle_with_o() {
        let mut v = ScanView::default();
        let mut o = overview();
        o.hosts[0].results[1].connected = true;
        v.set_overview(o);
        assert!(!v.show_connected);
        assert_eq!(v.visible().len(), 1);
        assert_eq!(v.hidden_connected(), 1);
        let out = render(&v, Style::plain());
        assert!(out.contains("1 connected hidden"), "{out}");
        assert!(
            out.contains("connected") && !out.contains("10.0.0.3"),
            "{out}"
        );
        v.handle_key(key(KeyCode::Char('o')));
        assert_eq!(v.visible().len(), 2);
        assert_eq!(v.hidden_connected(), 0);
        v.handle_key(key(KeyCode::Char('o')));
        assert_eq!(v.visible().len(), 1);
    }

    #[test]
    fn the_legend_lists_every_state() {
        let mut v = view();
        assert_eq!(v.handle_key(key(KeyCode::Char('?'))), Act::None);
        let out = render(&v, Style::plain());
        for state in crate::scan::model::ScanState::ALL {
            assert!(
                out.contains(state.label()),
                "{} missing\n{out}",
                state.label()
            );
        }
        // Any key closes it without acting.
        assert_eq!(v.handle_key(key(KeyCode::Char('d'))), Act::None);
        assert!(!v.help);
    }

    #[test]
    fn keys_pick_hosts_and_actions() {
        let mut v = view();
        // The first result is new and open.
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

    fn type_text(v: &mut ScanView, text: &str) {
        for c in text.chars() {
            v.handle_key(key(KeyCode::Char(c)));
        }
    }

    #[test]
    fn pairing_a_result_asks_for_the_code() {
        let mut v = view();
        v.handle_key(key(KeyCode::Down));
        assert_eq!(v.handle_key(key(KeyCode::Char('p'))), Act::None);
        assert_eq!(v.manual.as_ref().unwrap().target, "10.0.0.3:5555");
        type_text(&mut v, "12x45");
        v.handle_key(key(KeyCode::Backspace));
        assert_eq!(
            v.handle_key(key(KeyCode::Enter)),
            Act::Pair {
                target: "10.0.0.3:5555".into(),
                code: "12x4".into()
            }
        );
        assert!(v.manual.is_none());
        v.handle_key(key(KeyCode::Char('p')));
        assert_eq!(v.handle_key(key(KeyCode::Esc)), Act::None);
        assert!(v.manual.is_none());
    }

    #[test]
    fn manual_entry_connects_or_pairs_by_address() {
        let mut v = view();
        v.handle_key(key(KeyCode::Char('m')));
        // No address yet: stays open.
        assert_eq!(v.handle_key(key(KeyCode::Enter)), Act::None);
        assert!(v.manual.is_some());
        type_text(&mut v, "10.0.0.9:5555");
        assert_eq!(
            v.handle_key(key(KeyCode::Enter)),
            Act::ConnectTarget("10.0.0.9:5555".into())
        );
        assert!(v.manual.is_none());
        // Tab to the code: pairs.
        v.handle_key(key(KeyCode::Char('m')));
        type_text(&mut v, "10.0.0.9:37123");
        v.handle_key(key(KeyCode::Tab));
        // Enter without a code does nothing.
        assert_eq!(v.handle_key(key(KeyCode::Enter)), Act::None);
        type_text(&mut v, "123456");
        assert_eq!(
            v.handle_key(key(KeyCode::Enter)),
            Act::Pair {
                target: "10.0.0.9:37123".into(),
                code: "123456".into()
            }
        );
    }

    #[test]
    fn manual_entry_works_without_results() {
        let mut v = ScanView::default();
        v.handle_key(key(KeyCode::Char('m')));
        assert!(v.manual.is_some());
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
            "add device",
            "fnuc ★",
            "gk4 (offline)",
            "10.0.0.2:5555",
            "Pixel 4a",
            "open, no auth",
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
        v.manual = Some(ManualInput {
            target: "10.0.0.3:5555".into(),
            code: "12".into(),
            field: Field::Code,
        });
        let out = render(&v, Style::plain());
        assert!(out.contains("host:port: 10.0.0.3:5555"), "{out}");
        assert!(out.contains("pairing code: 12"), "{out}");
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
