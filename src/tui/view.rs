//! The TUI's model and rendering: pure, so a `TestBackend` can check it.

use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style as Sty};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Padding, Paragraph};

use crate::adb::DeviceView;
use crate::render::{kind_glyph, transport_glyph};
use crate::style::{Glyph, Style};
use crate::tui::panes::{self, Ui};

/// What a key press asks the main loop to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    None,
    Quit,
    Refresh,
    /// External scrcpy window (`adbhub scrcpy`).
    Scrcpy,
    /// Full-screen `adb shell`, the TUI stepping aside.
    Shell,
    Connect,
    /// Save a screenshot (`adbhub screenshot`) into the pictures directory.
    Screenshot,
    /// Show the device screen in the right pane and focus it.
    OpenScreen,
    /// Open an embedded shell in the right pane and focus it.
    OpenShell,
    /// Open the network scan view.
    OpenScan,
    /// Show the device log in the right pane and focus it.
    OpenLogcat,
}

/// The tabs of the right pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tab {
    #[default]
    Screen,
    Shell,
    Logcat,
    Info,
}

impl Tab {
    pub const ALL: [Tab; 4] = [Tab::Screen, Tab::Shell, Tab::Logcat, Tab::Info];

    pub fn title(self) -> &'static str {
        match self {
            Tab::Screen => "Screen",
            Tab::Shell => "Shell",
            Tab::Logcat => "Logcat",
            Tab::Info => "Info",
        }
    }

    pub fn next(self) -> Tab {
        match self {
            Tab::Screen => Tab::Shell,
            Tab::Shell => Tab::Logcat,
            Tab::Logcat => Tab::Info,
            Tab::Info => Tab::Screen,
        }
    }
}

/// Where the keys go.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Focus {
    #[default]
    List,
    Pane,
}

/// A confirmation (`confirm.connect`) waiting for y or n.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ask {
    pub action: Action,
    pub device: String,
    pub label: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Info,
    Ok,
    Err,
}

#[derive(Debug, Clone)]
pub struct Notice {
    pub level: Level,
    pub text: String,
}

/// Everything the screen shows.
#[derive(Debug, Default)]
pub struct Model {
    pub devices: Vec<DeviceView>,
    /// Serial of each device on this host's adb server (on a node).
    pub serials: Vec<Option<String>>,
    pub filter: String,
    pub filtering: bool,
    /// Position in [`Model::visible`].
    pub selected: usize,
    pub notice: Option<Notice>,
    /// Why the hub cannot be reached.
    pub error: Option<String>,
    /// The first answer came (or failed).
    pub loaded: bool,
    pub tick: usize,
    /// Dim text on the right of the header: the hub, or this node and its route.
    pub endpoint: String,
    pub tab: Tab,
    pub focus: Focus,
    pub ask: Option<Ask>,
    /// The network scan view, when open.
    pub scan: Option<crate::tui::scan::ScanView>,
    /// New (not known, not dismissed) devices the scans found: the marker on `n`.
    pub scan_new: usize,
}

/// "4 devices · 3 online · 1 via gk4".
pub fn summary(devices: &[DeviceView]) -> String {
    let online = devices.iter().filter(|d| d.online).count();
    let mut out = format!(
        "{} device{} · {online} online",
        devices.len(),
        if devices.len() == 1 { "" } else { "s" }
    );
    let mut nodes: Vec<&str> = devices.iter().filter_map(|d| d.server.as_deref()).collect();
    let via = nodes.len();
    nodes.sort_unstable();
    nodes.dedup();
    match nodes.as_slice() {
        [] => {}
        [one] => out.push_str(&format!(" · {via} via {one}")),
        _ => out.push_str(&format!(" · {via} via {} nodes", nodes.len())),
    }
    out
}

impl Model {
    /// Indexes into `devices` in display order: this host's first, then each node's
    /// (sorted by name), after the filter.
    pub fn visible(&self) -> Vec<usize> {
        let mut idx = crate::matching::candidates(&self.devices, &self.serials, &self.filter).0;
        idx.sort_by(|&a, &b| {
            let (da, db) = (&self.devices[a], &self.devices[b]);
            (da.server.is_some(), &da.server).cmp(&(db.server.is_some(), &db.server))
        });
        idx
    }

    pub fn selected_device(&self) -> Option<&DeviceView> {
        let vis = self.visible();
        vis.get(self.selected).map(|&i| &self.devices[i])
    }

    pub fn clamp(&mut self) {
        let n = self.visible().len();
        self.selected = self.selected.min(n.saturating_sub(1));
    }

    pub fn notify(&mut self, level: Level, text: impl Into<String>) {
        self.notice = Some(Notice {
            level,
            text: text.into(),
        });
    }

    pub fn handle_key(&mut self, key: crossterm::event::KeyEvent) -> Action {
        use crossterm::event::{KeyCode, KeyModifiers};
        let n = self.visible().len();
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && key.code == KeyCode::Char('c') {
            return Action::Quit;
        }
        match key.code {
            KeyCode::Down | KeyCode::Char('j') if !self.filtering || key.code == KeyCode::Down => {
                if n > 0 {
                    self.selected = (self.selected + 1) % n;
                }
                return Action::None;
            }
            KeyCode::Up | KeyCode::Char('k') if !self.filtering || key.code == KeyCode::Up => {
                if n > 0 {
                    self.selected = (self.selected + n - 1) % n;
                }
                return Action::None;
            }
            _ => {}
        }
        if self.filtering {
            match key.code {
                KeyCode::Esc => {
                    self.filter.clear();
                    self.filtering = false;
                    self.selected = 0;
                }
                KeyCode::Enter => self.filtering = false,
                KeyCode::Backspace => {
                    self.filter.pop();
                    self.clamp();
                }
                KeyCode::Char(c) if !ctrl => {
                    self.filter.push(c);
                    self.selected = 0;
                }
                _ => {}
            }
            return Action::None;
        }
        match key.code {
            KeyCode::Char('q') => Action::Quit,
            KeyCode::Esc if self.filter.is_empty() => Action::Quit,
            KeyCode::Esc => {
                self.filter.clear();
                self.selected = 0;
                Action::None
            }
            KeyCode::Char('/') => {
                self.filtering = true;
                Action::None
            }
            KeyCode::Char('r') => Action::Refresh,
            KeyCode::Enter => Action::OpenScreen,
            KeyCode::Char('s') => Action::OpenShell,
            KeyCode::Char('l') => Action::OpenLogcat,
            KeyCode::Char('S') => Action::Shell,
            KeyCode::Char('v') => Action::Scrcpy,
            KeyCode::Char('c') => Action::Connect,
            KeyCode::Char('n') => Action::OpenScan,
            KeyCode::Char('P') => Action::Screenshot,
            KeyCode::Char('i') => {
                self.tab = Tab::Info;
                Action::None
            }
            KeyCode::Tab => {
                self.tab = self.tab.next();
                Action::None
            }
            _ => Action::None,
        }
    }
}

// ---- looks --------------------------------------------------------------------

/// The palette: one accent, everything secondary dim; monochrome without colors.
#[derive(Clone, Copy)]
pub struct Theme {
    pub st: Style,
}

impl Theme {
    pub fn accent(&self) -> Sty {
        if self.st.color {
            Sty::default().fg(Color::Indexed(111))
        } else {
            Sty::default().add_modifier(Modifier::BOLD)
        }
    }

    pub fn dim(&self) -> Sty {
        if self.st.color {
            Sty::default().fg(Color::Indexed(245))
        } else {
            Sty::default().add_modifier(Modifier::DIM)
        }
    }

    pub fn bold(&self) -> Sty {
        Sty::default().add_modifier(Modifier::BOLD)
    }

    pub fn selected(&self) -> Sty {
        if self.st.color {
            Sty::default().bg(Color::Indexed(236))
        } else {
            Sty::default().add_modifier(Modifier::REVERSED)
        }
    }

    pub fn color(&self, c: Color) -> Sty {
        if self.st.color {
            Sty::default().fg(c)
        } else {
            Sty::default()
        }
    }

    pub fn icon(&self, g: Glyph) -> &'static str {
        self.st.icon(g)
    }

    pub fn state(&self, state: &str) -> Sty {
        match state {
            "device" | "online" => self.color(Color::Green),
            "offline" => self.color(Color::Red),
            "unauthorized" | "authorizing" | "connecting" => self.color(Color::Yellow),
            _ => self.dim(),
        }
    }
}

fn width(spans: &[Span<'_>]) -> usize {
    spans.iter().map(|s| s.content.chars().count()).sum()
}

/// `left` and `right` on one line of `w` cells.
pub fn split_line<'a>(mut left: Vec<Span<'a>>, right: Vec<Span<'a>>, w: usize) -> Vec<Span<'a>> {
    let gap = w.saturating_sub(width(&left) + width(&right)).max(1);
    left.push(Span::raw(" ".repeat(gap)));
    left.extend(right);
    left
}

fn dot(th: &Theme, d: &DeviceView) -> Span<'static> {
    let glyph = if th.st.icons {
        Glyph::Dot.icon()
    } else if d.online {
        "*"
    } else {
        "-"
    };
    Span::styled(glyph, th.state(&d.state))
}

/// The two lines of one device row.
fn device_lines<'a>(
    th: &Theme,
    d: &'a DeviceView,
    local: Option<&'a str>,
    selected: bool,
    w: usize,
) -> [Line<'a>; 2] {
    let marker = match (selected, th.st.icons) {
        (true, true) => "▌",
        (true, false) => ">",
        (false, _) => " ",
    };
    let mut left = vec![
        Span::styled(marker, th.accent()),
        Span::raw(" "),
        dot(th, d),
        Span::raw(" "),
    ];
    if th.st.icons {
        left.push(Span::styled(th.icon(kind_glyph(d)), th.dim()));
        left.push(Span::raw(" "));
    }
    left.push(Span::styled(d.label.as_str(), th.bold()));
    if d.label != d.id {
        left.push(Span::styled(format!("  {}", d.id), th.dim()));
    }
    let mut right = Vec::new();
    if d.confirm.connect && th.st.icons {
        right.push(Span::styled(th.icon(Glyph::Lock), th.color(Color::Yellow)));
        right.push(Span::raw("  "));
    }
    let transport = match d.transport.as_deref() {
        _ if !d.online => Span::styled(
            th.st.with_icon(Glyph::Offline, "offline"),
            th.color(Color::Red),
        ),
        Some(t) => Span::styled(th.st.with_icon(transport_glyph(t), t), th.dim()),
        None => Span::styled("", th.dim()),
    };
    right.push(transport);
    let line1 = Line::from(split_line(left, right, w.saturating_sub(1)));

    let indent = if th.st.icons { 6 } else { 4 };
    let mut meta: Vec<Span> = vec![Span::raw(" ".repeat(indent))];
    let mut parts: Vec<Span> = Vec::new();
    if d.state != "device" && d.online || (!d.online && d.state != "offline") {
        parts.push(Span::styled(d.state.clone(), th.state(&d.state)));
    }
    if let Some(m) = &d.model {
        parts.push(Span::styled(m.as_str(), th.dim()));
    }
    if let Some(s) = &d.serial {
        parts.push(Span::styled(s.as_str(), th.dim()));
    }
    if let Some(l) = local {
        parts.push(Span::styled(th.st.with_icon(Glyph::Link, l), th.accent()));
    }
    if let Some(node) = &d.server {
        parts.push(Span::styled(
            th.st.with_icon(Glyph::Node, &format!("via {node}")),
            th.dim(),
        ));
    }
    for (i, p) in parts.into_iter().enumerate() {
        if i > 0 {
            meta.push(Span::styled(" · ", th.dim()));
        }
        meta.push(p);
    }
    let line2 = Line::from(meta);
    if selected {
        [line1.style(th.selected()), line2.style(th.selected())]
    } else {
        [line1, line2]
    }
}

pub fn centered<'a>(lines: Vec<Line<'a>>, area: Rect) -> Paragraph<'a> {
    let top = (area.height as usize).saturating_sub(lines.len()) / 2;
    let mut all = vec![Line::raw(""); top];
    all.extend(lines);
    Paragraph::new(all).alignment(Alignment::Center)
}

pub fn spinner(th: &Theme, tick: usize) -> &'static str {
    const BRAILLE: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
    const ASCII: [&str; 4] = ["|", "/", "-", "\\"];
    if th.st.icons {
        BRAILLE[tick % BRAILLE.len()]
    } else {
        ASCII[tick % ASCII.len()]
    }
}

pub fn hints<'a>(th: &Theme, items: &[(&'a str, &'a str)]) -> Line<'a> {
    let mut spans = Vec::new();
    for (i, (key, what)) in items.iter().enumerate() {
        if i > 0 {
            spans.push(Span::styled(" · ", th.dim()));
        }
        spans.push(Span::styled(*key, th.accent()));
        spans.push(Span::styled(format!(" {what}"), th.dim()));
    }
    Line::from(spans)
}

/// Draw the whole screen.
pub fn draw(f: &mut Frame<'_>, m: &Model, th: &Theme, ui: &mut Ui) {
    if let Some(scan) = &m.scan {
        crate::tui::scan::draw(f, scan, m.notice.as_ref(), th);
        return;
    }
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(th.dim())
        .padding(Padding::new(2, 2, 1, 0));
    let inner = block.inner(f.area());
    f.render_widget(block, f.area());
    let [head, _, body, foot] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(2),
    ])
    .areas(inner);
    let w = inner.width as usize;

    // Header: name and counts on the left, the hub or node on the right.
    let mut left = vec![Span::styled(
        th.st.with_icon(Glyph::App, "adbhub"),
        th.accent().add_modifier(Modifier::BOLD),
    )];
    if m.loaded && !m.devices.is_empty() {
        left.push(Span::styled(
            format!("   {}", summary(&m.devices)),
            th.dim(),
        ));
    }
    let right = vec![Span::styled(m.endpoint.as_str(), th.dim())];
    f.render_widget(Paragraph::new(Line::from(split_line(left, right, w))), head);

    // Body: the device list on the left, the tabs on the right. A narrow terminal
    // shows one of them, whichever has the focus.
    let list_w = (inner.width * 35 / 100).clamp(38, 52);
    let (list_area, pane_area) = if inner.width >= 84 {
        let [l, _, r] = Layout::horizontal([
            Constraint::Length(list_w),
            Constraint::Length(2),
            Constraint::Min(20),
        ])
        .areas(body);
        (Some(l), Some(r))
    } else if m.focus == Focus::Pane {
        (None, Some(body))
    } else {
        (Some(body), None)
    };
    if let Some(area) = list_area {
        draw_list(f, m, th, area);
    }
    if let Some(area) = pane_area {
        panes::draw(f, m, th, ui, area);
    }

    // Footer: a notice, then the keys.
    let [note, keys] = Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).areas(foot);
    if let Some(n) = &m.notice {
        let style = match n.level {
            Level::Info => th.accent(),
            Level::Ok => th.color(Color::Green),
            Level::Err => th.color(Color::Red),
        };
        f.render_widget(Paragraph::new(Line::styled(n.text.as_str(), style)), note);
    }
    let scan_label = if m.scan_new > 0 {
        format!("network scan ★{}", m.scan_new)
    } else {
        "network scan".to_owned()
    };
    let line = if m.ask.is_some() {
        hints(th, &[("y", "yes, connect"), ("n", "cancel")])
    } else if m.filtering {
        hints(th, &[("↑↓", "navigate"), ("⏎", "accept"), ("esc", "clear")])
    } else if m.focus == Focus::Pane {
        match m.tab {
            Tab::Screen => hints(
                th,
                &[
                    ("click", "tap"),
                    ("drag", "swipe"),
                    ("wheel", "scroll"),
                    ("type", "text"),
                    ("^H/^B/^S/^P", "home/back/apps/power"),
                    ("F10", "screenshot"),
                    ("^]", "back to list"),
                ],
            ),
            Tab::Shell => hints(
                th,
                &[("shift+pgup/pgdn", "scrollback"), ("^]", "back to list")],
            ),
            // The tab draws its own keys.
            Tab::Logcat => Line::raw(""),
            Tab::Info => hints(
                th,
                &[
                    ("P", "screenshot"),
                    ("^]", "back to list"),
                    ("tab", "next tab"),
                ],
            ),
        }
    } else {
        hints(
            th,
            &[
                ("↑↓", "navigate"),
                ("⏎", "screen"),
                ("s", "shell"),
                ("l", "log"),
                ("S", "full shell"),
                ("v", "scrcpy"),
                ("c", "connect"),
                ("n", scan_label.as_str()),
                ("P", "screenshot"),
                ("tab", "tabs"),
                ("/", "filter"),
                ("q", "quit"),
            ],
        )
    };
    f.render_widget(Paragraph::new(line), keys);

    if let Some(ask) = &m.ask {
        draw_ask(f, th, ask);
    }
}

/// The confirmation dialog.
fn draw_ask(f: &mut Frame<'_>, th: &Theme, ask: &Ask) {
    let area = f.area();
    let w = 52.min(area.width);
    let h = 7.min(area.height);
    let rect = Rect::new(
        area.x + (area.width - w) / 2,
        area.y + (area.height - h) / 2,
        w,
        h,
    );
    f.render_widget(ratatui::widgets::Clear, rect);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(th.accent())
        .padding(Padding::new(2, 2, 1, 0))
        .title(Span::styled(
            th.st.with_icon(Glyph::Lock, " Confirm "),
            th.accent(),
        ));
    let inner = block.inner(rect);
    f.render_widget(block, rect);
    let lines = vec![
        Line::from(vec![
            Span::raw("Connect to "),
            Span::styled(ask.label.as_str(), th.bold()),
            Span::raw("?"),
        ]),
        Line::raw(""),
        hints(th, &[("y", "yes"), ("n", "no")]),
    ];
    f.render_widget(Paragraph::new(lines), inner);
}

/// The filter box and the device rows.
fn draw_list(f: &mut Frame<'_>, m: &Model, th: &Theme, area: Rect) {
    let show_filter = m.filtering || !m.filter.is_empty();
    let [filter, list] = Layout::vertical([
        Constraint::Length(u16::from(show_filter)),
        Constraint::Min(1),
    ])
    .areas(area);
    let w = area.width as usize;
    if show_filter {
        let mut spans = vec![
            Span::styled("/ ", th.accent()),
            Span::raw(m.filter.as_str()),
        ];
        if m.filtering {
            spans.push(Span::styled("▏", th.accent()));
        }
        f.render_widget(Paragraph::new(Line::from(spans)), filter);
    }

    // Body.
    let vis = m.visible();
    if let (Some(err), true) = (&m.error, m.devices.is_empty()) {
        let lines = vec![
            Line::styled(
                "Cannot reach adbhub",
                th.color(Color::Red).add_modifier(Modifier::BOLD),
            ),
            Line::styled(err.as_str(), th.dim()),
            Line::raw(""),
            Line::styled(format!("{} retrying", spinner(th, m.tick)), th.dim()),
        ];
        f.render_widget(centered(lines, list), list);
    } else if !m.loaded {
        let lines = vec![Line::styled(
            format!("{} connecting", spinner(th, m.tick)),
            th.dim(),
        )];
        f.render_widget(centered(lines, list), list);
    } else if vis.is_empty() {
        let text = if m.filter.is_empty() {
            "No devices yet".to_owned()
        } else {
            format!("No device matches “{}”", m.filter)
        };
        let lines = vec![
            Line::styled(text, th.bold()),
            Line::styled(
                if m.filter.is_empty() {
                    "Plug one in, or add it to the hub's configuration."
                } else {
                    "Esc clears the filter."
                },
                th.dim(),
            ),
        ];
        f.render_widget(centered(lines, list), list);
    } else {
        let mut lines: Vec<Line> = Vec::new();
        let mut sel_end = 0;
        let mut group: Option<&Option<String>> = None;
        for (pos, &i) in vis.iter().enumerate() {
            let d = &m.devices[i];
            if group != Some(&d.server) {
                if group.is_some() {
                    lines.push(Line::raw(""));
                }
                let title = match &d.server {
                    None => "LOCAL".to_owned(),
                    Some(n) => format!("VIA {}", n.to_uppercase()),
                };
                lines.push(Line::styled(
                    format!("  {title}"),
                    th.dim().add_modifier(Modifier::BOLD),
                ));
                group = Some(&d.server);
            }
            let local = m.serials.get(i).and_then(|s| s.as_deref());
            let selected = pos == m.selected;
            let [a, b] = device_lines(th, d, local, selected, w);
            lines.push(a);
            lines.push(b);
            if selected {
                sel_end = lines.len();
            }
            lines.push(Line::raw(""));
        }
        let offset = sel_end.saturating_sub(list.height as usize);
        let shown: Vec<Line> = lines.into_iter().skip(offset).collect();
        f.render_widget(Paragraph::new(shown), list);
    }
}

#[cfg(test)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use super::*;
    use crate::render::tests::view;

    fn dump(terminal: &Terminal<TestBackend>) -> String {
        let buf = terminal.backend().buffer();
        let w = buf.area.width as usize;
        buf.content()
            .chunks(w)
            .map(|row| {
                row.iter()
                    .map(|c| c.symbol())
                    .collect::<String>()
                    .trim_end()
                    .to_owned()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn render(m: &Model, st: Style, w: u16, h: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
        terminal
            .draw(|f| draw(f, m, &Theme { st }, &mut Ui::default()))
            .unwrap();
        dump(&terminal)
    }

    fn model() -> Model {
        Model {
            devices: vec![
                view("zf10", "device", Some("usb"), None),
                view("p11", "device", Some("tcp"), Some("gk4")),
                view("mp4", "offline", None, None),
            ],
            serials: vec![None, Some("127.0.0.1:55556".into()), None],
            loaded: true,
            endpoint: "ge2 · fnuc:5038".into(),
            ..Model::default()
        }
    }

    #[test]
    fn summary_counts_devices_online_and_via() {
        assert_eq!(
            summary(&model().devices),
            "3 devices · 2 online · 1 via gk4"
        );
        assert_eq!(summary(&model().devices[..1]), "1 device · 1 online");
    }

    #[test]
    fn groups_local_before_nodes_and_filters() {
        let mut m = model();
        let order: Vec<&str> = m
            .visible()
            .iter()
            .map(|&i| m.devices[i].id.as_str())
            .collect();
        assert_eq!(order, vec!["zf10", "mp4", "p11"]);
        m.filter = "p1".into();
        assert_eq!(m.visible().len(), 1);
        m.filter = "pixel".into();
        assert_eq!(m.visible().len(), 3);
    }

    #[test]
    fn renders_rows_groups_header_and_hints() {
        let out = render(
            &model(),
            Style {
                color: false,
                icons: false,
            },
            150,
            26,
        );
        for want in [
            "adbhub",
            "3 devices · 2 online · 1 via gk4",
            "ge2 · fnuc:5038",
            "LOCAL",
            "VIA GK4",
            "zf10",
            "usb",
            "127.0.0.1:55556",
            "via gk4",
            "↑↓ navigate · ⏎ screen · s shell · l log · S full shell · v scrcpy · c connect · n network scan · P screenshot · tab tabs · / filter · q quit",
            "Screen │ Shell │ Logcat │ Info",
            "Press ⏎ to show the screen",
        ] {
            assert!(out.contains(want), "missing {want:?}\n{out}");
        }
        assert!(
            out.contains('╭') && out.contains('╯'),
            "rounded border\n{out}"
        );
        // No Nerd Font glyphs without icons.
        assert!(out.chars().all(|c| c < '\u{f0000}'), "{out}");
        assert!(out.contains("> "), "selection marker\n{out}");
    }

    #[test]
    fn icons_show_glyphs() {
        let out = render(
            &model(),
            Style {
                color: false,
                icons: true,
            },
            150,
            26,
        );
        for g in [
            Glyph::App,
            Glyph::Usb,
            Glyph::Wifi,
            Glyph::Tablet,
            Glyph::Phone,
            Glyph::Lock,
            Glyph::Node,
            Glyph::Link,
        ] {
            assert!(out.contains(g.icon()), "missing {g:?}\n{out}");
        }
        assert!(out.contains('▌'));
    }

    #[test]
    fn new_scan_findings_mark_the_scan_key() {
        let mut m = model();
        assert!(!render(&m, Style::plain(), 160, 20).contains('★'));
        m.scan_new = 2;
        let out = render(&m, Style::plain(), 160, 20);
        assert!(out.contains("n network scan ★2"), "{out}");
    }

    #[test]
    fn empty_and_error_states_are_friendly() {
        let mut m = Model {
            loaded: true,
            ..Model::default()
        };
        let out = render(&m, Style::plain(), 80, 20);
        assert!(out.contains("No devices yet"), "{out}");
        m.error = Some("connection refused".into());
        let out = render(&m, Style::plain(), 80, 20);
        assert!(
            out.contains("Cannot reach adbhub")
                && out.contains("connection refused")
                && out.contains("retrying"),
            "{out}"
        );
        let m = Model::default();
        assert!(render(&m, Style::plain(), 80, 20).contains("connecting"));
        let mut m = model();
        m.filter = "zzz".into();
        assert!(render(&m, Style::plain(), 80, 20).contains("No device matches “zzz”"));
    }

    #[test]
    fn filter_box_and_keys() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let key = |c| KeyEvent::new(c, KeyModifiers::NONE);
        let mut m = model();
        assert_eq!(m.handle_key(key(KeyCode::Char('/'))), Action::None);
        assert!(m.filtering);
        // While filtering, letters (even q, s, j) are text.
        for c in "p11".chars() {
            m.handle_key(key(KeyCode::Char(c)));
        }
        assert_eq!(m.filter, "p11");
        let out = render(&m, Style::plain(), 80, 20);
        assert!(out.contains("/ p11▏") && out.contains("⏎ accept"), "{out}");
        assert_eq!(m.visible().len(), 1);
        m.handle_key(key(KeyCode::Enter));
        assert!(!m.filtering);
        // Esc clears the filter first, then quits.
        assert_eq!(m.handle_key(key(KeyCode::Esc)), Action::None);
        assert!(m.filter.is_empty());
        assert_eq!(m.handle_key(key(KeyCode::Esc)), Action::Quit);
        assert_eq!(m.handle_key(key(KeyCode::Char('s'))), Action::OpenShell);
        assert_eq!(m.handle_key(key(KeyCode::Char('S'))), Action::Shell);
        assert_eq!(m.handle_key(key(KeyCode::Char('l'))), Action::OpenLogcat);
        assert_eq!(m.handle_key(key(KeyCode::Char('v'))), Action::Scrcpy);
        assert_eq!(m.handle_key(key(KeyCode::Enter)), Action::OpenScreen);
        assert_eq!(m.handle_key(key(KeyCode::Char('c'))), Action::Connect);
        assert_eq!(m.handle_key(key(KeyCode::Char('P'))), Action::Screenshot);
        // Navigation wraps.
        m.handle_key(key(KeyCode::Up));
        assert_eq!(m.selected, 2);
        m.handle_key(key(KeyCode::Down));
        assert_eq!(m.selected, 0);
    }

    #[test]
    fn long_lists_scroll_to_the_selection() {
        let mut m = Model {
            loaded: true,
            ..Model::default()
        };
        for i in 0..20 {
            m.devices
                .push(view(&format!("d{i:02}"), "device", Some("usb"), None));
        }
        m.selected = 19;
        let out = render(&m, Style::plain(), 80, 14);
        assert!(out.contains("d19"), "{out}");
        assert!(!out.contains("d00"), "{out}");
    }

    #[test]
    fn colored_render_uses_the_accent_and_state_colors() {
        let m = model();
        let mut terminal = Terminal::new(TestBackend::new(150, 26)).unwrap();
        let th = Theme {
            st: Style {
                color: true,
                icons: true,
            },
        };
        terminal
            .draw(|f| draw(f, &m, &th, &mut Ui::default()))
            .unwrap();
        let buf = terminal.backend().buffer();
        let fg: Vec<Color> = buf.content().iter().map(|c| c.fg).collect();
        assert!(fg.contains(&Color::Indexed(111)), "accent");
        assert!(fg.contains(&Color::Green) && fg.contains(&Color::Red));
        // Monochrome uses no colors at all.
        let mut terminal = Terminal::new(TestBackend::new(150, 26)).unwrap();
        let th = Theme {
            st: Style {
                color: false,
                icons: true,
            },
        };
        terminal
            .draw(|f| draw(f, &m, &th, &mut Ui::default()))
            .unwrap();
        assert!(
            terminal
                .backend()
                .buffer()
                .content()
                .iter()
                .all(|c| c.fg == Color::Reset && c.bg == Color::Reset)
        );
    }

    #[test]
    fn right_pane_tabs_info_and_focus_hints() {
        let plain = Style::plain();
        let mut m = model();
        m.tab = Tab::Shell;
        let out = render(&m, plain, 150, 26);
        assert!(out.contains("Press s to open a shell"), "{out}");
        m.tab = Tab::Info;
        let out = render(&m, plain, 150, 26);
        for want in ["serial", "zf10-serial", "PIXEL", "usb"] {
            assert!(out.contains(want), "{want}\n{out}");
        }
        m.tab = Tab::Screen;
        m.focus = Focus::Pane;
        let out = render(&m, plain, 150, 26);
        assert!(
            out.contains("click tap · drag swipe · wheel scroll"),
            "{out}"
        );
        assert!(out.contains("^] back to list"), "{out}");
        m.tab = Tab::Shell;
        assert!(render(&m, plain, 150, 26).contains("shift+pgup/pgdn scrollback"));
    }

    #[test]
    fn narrow_terminals_show_one_side() {
        let mut m = model();
        let out = render(&m, Style::plain(), 70, 24);
        assert!(out.contains("zf10") && !out.contains("Screen │"), "{out}");
        m.focus = Focus::Pane;
        let out = render(&m, Style::plain(), 70, 24);
        assert!(out.contains("Screen │") && !out.contains("LOCAL"), "{out}");
    }

    #[test]
    fn confirm_dialog_and_tab_keys() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let mut m = model();
        m.ask = Some(Ask {
            action: Action::OpenScreen,
            device: "p11".into(),
            label: "Pixel 11".into(),
        });
        let out = render(&m, Style::plain(), 150, 26);
        assert!(
            out.contains("Connect to Pixel 11?") && out.contains("y yes · n no"),
            "{out}"
        );
        let mut m = model();
        let tab = KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE);
        assert_eq!(m.handle_key(tab), Action::None);
        assert_eq!(m.tab, Tab::Shell);
        m.handle_key(KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE));
        assert_eq!(m.tab, Tab::Info);
    }

    #[test]
    fn layout_dump() {
        let out = render(
            &model(),
            Style {
                color: false,
                icons: true,
            },
            150,
            24,
        );
        println!("{out}");
        assert!(out.lines().count() == 24);
    }
}
