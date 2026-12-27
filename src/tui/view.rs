//! The TUI's model and rendering: pure, so a `TestBackend` can check it.

use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style as Sty};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Padding, Paragraph, Wrap};

use crate::adb::DeviceView;
use crate::keycodes::{self, Key};
use crate::render::{kind_glyph, transport_glyph};
use crate::style::{Glyph, Style};
use crate::tui::layout::{self, Mode, Plan, Rows};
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
    /// Open the notification view of the selected device.
    OpenNotifications,
    /// Open the app view (apps, their actions, APK install) of the selected device.
    OpenApps,
    /// Show the device log in the right pane and focus it.
    OpenLogcat,
    /// Press a device key (home, back, volume, ...).
    Press(Key),
    /// Show the device's media volume (level, range, mute).
    ShowVolume,
    /// Unlock with the PIN the hub has for the device.
    Unlock,
    /// Put the device id in the terminal's clipboard.
    CopyId,
    /// Drop the device's network adb connection.
    Disconnect,
}

impl Action {
    /// Whether `confirm.connect` makes this ask first: what connects to the
    /// device or turns its screen on, not a key like Home or Volume up.
    pub fn needs_connect_confirmation(self) -> bool {
        match self {
            Action::Press(key) => key.wakes,
            Action::CopyId
            | Action::ShowVolume
            | Action::Disconnect
            | Action::None
            | Action::Quit
            | Action::Refresh
            | Action::OpenScan
            | Action::OpenNotifications
            | Action::OpenApps => false,
            _ => true,
        }
    }
}

/// One line of the action menu (`a`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuItem {
    /// Pressed inside the menu to run it.
    pub hotkey: char,
    pub label: &'static str,
    pub action: Action,
    /// Starts a new group (a gap above it).
    pub gap: bool,
}

/// The actions the menu offers a device: everything for an online one (a TV
/// also gets select), connect and copy for an offline one.
pub fn menu_items(d: &DeviceView) -> Vec<MenuItem> {
    let item = |hotkey, label, action, gap| MenuItem {
        hotkey,
        label,
        action,
        gap,
    };
    let press = |name: &str| Action::Press(keycodes::find(name).expect("a known key"));
    let mut out = Vec::new();
    if d.online {
        out.push(item('w', "Screen on", press("wake"), false));
        out.push(item('x', "Screen off", press("sleep"), false));
        out.push(item('h', "Home", press("home"), true));
        out.push(item('b', "Back", press("back"), false));
        if d.form_factor == "tv" {
            out.push(item('o', "Select (d-pad centre)", press("select"), false));
        }
        out.push(item('p', "Power button", press("power"), false));
        out.push(item('+', "Volume up", press("volume-up"), true));
        out.push(item('-', "Volume down", press("volume-down"), false));
        out.push(item('m', "Mute / unmute", press("mute"), false));
        out.push(item('v', "Show volume", Action::ShowVolume, false));
        if d.can_unlock {
            out.push(item('u', "Unlock", Action::Unlock, true));
        }
        let gap = !d.can_unlock;
        out.push(item('P', "Screenshot", Action::Screenshot, gap));
        out.push(item('e', "Open screen", Action::OpenScreen, true));
        out.push(item('s', "Shell", Action::OpenShell, false));
        out.push(item('l', "Logcat", Action::OpenLogcat, false));
        out.push(item('N', "Notifications", Action::OpenNotifications, false));
        out.push(item('A', "Apps (install, manage)", Action::OpenApps, false));
        out.push(item('i', "Device info", Action::None, false));
    }
    out.push(item('c', "Connect", Action::Connect, d.online));
    if d.online && d.transport.as_deref() == Some("tcp") {
        out.push(item('d', "Disconnect", Action::Disconnect, false));
    }
    out.push(item('y', "Copy device id", Action::CopyId, false));
    out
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
    /// Joining a phone, over the add-device view.
    pub join: Option<crate::tui::join::JoinView>,
    /// New (not known, not dismissed) devices the scans found: the marker on `n`.
    pub scan_new: usize,
    /// The notification view, when open.
    pub notifs: Option<crate::tui::notifs::NotifView>,
    /// The app view, when open.
    pub apps: Option<crate::tui::apps::AppsView>,
    /// The key list popup (`?`).
    pub help: bool,
    /// The action menu (`a`): the selected row.
    pub menu: Option<usize>,
}

/// "3/4 online", for a narrow header.
pub fn summary_short(devices: &[DeviceView]) -> String {
    let online = devices.iter().filter(|d| d.online).count();
    format!("{online}/{} online", devices.len())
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
        if self.help {
            self.help = false;
            return Action::None;
        }
        if let Some(row) = self.menu {
            return self.menu_key(key, row);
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
            KeyCode::Char('?') => {
                self.help = true;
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
            KeyCode::Char('N') => Action::OpenNotifications,
            KeyCode::Char('A') => Action::OpenApps,
            KeyCode::Char('P') => Action::Screenshot,
            KeyCode::Char('a') if n > 0 => {
                self.menu = Some(0);
                Action::None
            }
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

impl Model {
    /// A key while the action menu is open: move, run, or close.
    fn menu_key(&mut self, key: crossterm::event::KeyEvent, row: usize) -> Action {
        use crossterm::event::KeyCode;
        let items = self.selected_device().map(menu_items).unwrap_or_default();
        let n = items.len();
        let run = |m: &mut Model, i: usize| {
            m.menu = None;
            match items.get(i).map(|it| (it.action, it.label)) {
                // "Device info" is a tab, not an action of the main loop.
                Some((Action::None, "Device info")) => {
                    m.tab = Tab::Info;
                    Action::None
                }
                Some((action, _)) => action,
                None => Action::None,
            }
        };
        match key.code {
            KeyCode::Esc | KeyCode::Char('q' | 'a') => {
                self.menu = None;
                Action::None
            }
            KeyCode::Down | KeyCode::Char('j') if n > 0 => {
                self.menu = Some((row + 1) % n);
                Action::None
            }
            KeyCode::Up | KeyCode::Char('k') if n > 0 => {
                self.menu = Some((row + n - 1) % n);
                Action::None
            }
            KeyCode::Enter => run(self, row),
            KeyCode::Char(c) => match items.iter().position(|it| it.hotkey == c) {
                Some(i) => run(self, i),
                None => Action::None,
            },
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

/// `left` and `right` on one line of `w` cells; what does not fit is clipped, the
/// right side going first.
fn fit_row<'a>(left: Vec<Span<'a>>, right: Vec<Span<'a>>, w: usize) -> Vec<Span<'a>> {
    let (lw, rw) = (layout::text_width(&left), layout::text_width(&right));
    if lw + rw < w {
        split_line(left, right, w)
    } else if rw + 9 <= w {
        let mut l = layout::clip_spans(left, w - rw - 1);
        l.push(Span::raw(" "));
        l.extend(right);
        l
    } else {
        layout::clip_spans(left, w)
    }
}

/// The lines of one device row: one, or two (and a blank one after, when `rows` is
/// `Full`).
fn device_lines<'a>(
    th: &Theme,
    d: &'a DeviceView,
    local: Option<&'a str>,
    selected: bool,
    w: usize,
    rows: Rows,
) -> Vec<Line<'a>> {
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
    if d.label != d.id && rows != Rows::One {
        left.push(Span::styled(format!("  {}", d.id), th.dim()));
    }
    let mut right = Vec::new();
    if d.rooted == Some(true) {
        // Short on narrow rows, where the label needs the room.
        let text = match rows {
            Rows::One if th.st.icons => th.icon(Glyph::Root).to_owned(),
            Rows::One => "#".to_owned(),
            _ => th.st.with_icon(Glyph::Root, "root"),
        };
        right.push(Span::styled(text, th.color(Color::Yellow)));
        right.push(Span::raw(if rows == Rows::One { " " } else { "  " }));
    }
    if d.confirm.connect && th.st.icons {
        right.push(Span::styled(th.icon(Glyph::Lock), th.color(Color::Yellow)));
        right.push(Span::raw(if rows == Rows::One { " " } else { "  " }));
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
    let budget = w.saturating_sub(1);
    let line1 = Line::from(fit_row(left, right, budget));
    let mut lines = vec![line1];

    if rows != Rows::One {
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
        lines.push(Line::from(layout::clip_spans(meta, budget)));
    }
    if selected {
        lines = lines.into_iter().map(|l| l.style(th.selected())).collect();
    }
    lines
}

pub fn centered<'a>(lines: Vec<Line<'a>>, area: Rect) -> Paragraph<'a> {
    let top = (area.height as usize).saturating_sub(lines.len()) / 2;
    let mut all = vec![Line::raw(""); top];
    all.extend(lines);
    Paragraph::new(all)
        .alignment(Alignment::Center)
        .wrap(Wrap { trim: true })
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

/// The header line: name and counts on the left, the hub or node on the right. It
/// falls back to shorter forms until one fits `w`; in the single-column pane view it
/// is a breadcrumb (device and tab) instead.
fn header<'a>(m: &'a Model, th: &Theme, plan: &Plan) -> Line<'a> {
    let w = plan.head.width as usize;
    let app = || {
        Span::styled(
            th.st.with_icon(Glyph::App, "adbhub"),
            th.accent().add_modifier(Modifier::BOLD),
        )
    };
    let crumb = |text: String| Span::styled(text, th.dim());
    let mut lefts: Vec<Vec<Span>> = Vec::new();
    let device = m.selected_device();
    match device {
        Some(d) if plan.mode == Mode::Single && m.focus == Focus::Pane => {
            let tab = Span::styled(m.tab.title(), th.accent());
            let name = Span::styled(d.label.as_str(), th.bold());
            lefts.push(vec![
                app(),
                crumb(" › ".into()),
                name.clone(),
                crumb(" › ".into()),
                tab.clone(),
            ]);
            lefts.push(vec![name.clone(), crumb(" › ".into()), tab]);
            lefts.push(vec![name]);
        }
        _ => {
            if m.loaded && !m.devices.is_empty() {
                lefts.push(vec![
                    app(),
                    Span::styled(format!("   {}", summary(&m.devices)), th.dim()),
                ]);
                lefts.push(vec![
                    app(),
                    Span::styled(format!("  {}", summary_short(&m.devices)), th.dim()),
                ]);
            }
            lefts.push(vec![app()]);
        }
    }
    let right = Span::styled(m.endpoint.as_str(), th.dim());
    let rw = right.content.chars().count();
    for left in &lefts {
        let lw = layout::text_width(left);
        if lw + 2 + rw <= w && rw > 0 {
            return Line::from(split_line(left.clone(), vec![right.clone()], w));
        }
        if lw <= w {
            return Line::from(left.clone());
        }
    }
    let last = lefts.pop().unwrap_or_default();
    Line::from(layout::clip_spans(last, w))
}

/// The keys of the footer, as many as fit `w`.
fn footer_keys<'a>(m: &Model, th: &Theme, scan_label: &'a str, w: usize) -> Line<'a> {
    if m.ask.is_some() {
        hints(th, &[("y", "yes"), ("n", "cancel")])
    } else if m.filtering {
        layout::hints_fit(
            th,
            &[
                ("↑↓", "navigate", 1),
                ("⏎", "accept", 0),
                ("esc", "clear", 0),
            ],
            w,
        )
    } else if m.focus == Focus::Pane {
        match m.tab {
            Tab::Screen => layout::hints_fit(
                th,
                &[
                    ("click", "tap", 5),
                    ("drag", "swipe", 5),
                    ("wheel", "scroll", 6),
                    ("type", "text", 4),
                    ("Alt+HBSPM", "device keys", 4),
                    ("F10", "screenshot", 2),
                    ("Alt+Shift+Q", "quit", 1),
                    ("^]/Esc Esc", "back to list", 0),
                ],
                w,
            ),
            Tab::Shell => layout::hints_fit(
                th,
                &[
                    ("shift+pgup/pgdn", "scrollback", 2),
                    ("Alt+Shift+Q", "quit", 1),
                    ("^]/Esc Esc", "back to list", 0),
                ],
                w,
            ),
            // The tab draws its own keys.
            Tab::Logcat => Line::raw(""),
            Tab::Info => layout::hints_fit(
                th,
                &[
                    ("P", "screenshot", 2),
                    ("tab", "next tab", 1),
                    ("^]", "back to list", 0),
                ],
                w,
            ),
        }
    } else {
        layout::hints_fit(
            th,
            &[
                ("↑↓", "navigate", 3),
                ("⏎", "screen", 1),
                ("a", "actions", 2),
                ("s", "shell", 2),
                ("l", "log", 3),
                ("S", "full shell", 6),
                ("v", "scrcpy", 6),
                ("c", "connect", 5),
                ("n", scan_label, 3),
                ("N", "notifications", 8),
                ("A", "apps", 7),
                ("P", "screenshot", 7),
                ("tab", "tabs", 4),
                ("/", "filter", 3),
                ("q", "quit", 1),
                ("?", "help", 0),
            ],
            w,
        )
    }
}

/// Draw the whole screen.
pub fn draw(f: &mut Frame<'_>, m: &Model, th: &Theme, ui: &mut Ui) {
    let area = f.area();
    if layout::too_small(area) {
        draw_too_small(f, th, area);
        return;
    }
    if let Some(join) = &m.join {
        crate::tui::join::draw(f, join, m.notice.as_ref(), th);
        return;
    }
    if let Some(scan) = &m.scan {
        crate::tui::scan::draw(f, scan, m.notice.as_ref(), th);
        return;
    }
    if let Some(notifs) = &m.notifs {
        crate::tui::notifs::draw(f, notifs, m.notice.as_ref(), th);
        return;
    }
    if let Some(apps) = &m.apps {
        crate::tui::apps::draw(f, apps, m.notice.as_ref(), th);
        return;
    }
    let plan = Plan::new(area, m);
    if plan.chrome {
        f.render_widget(layout::chrome_block().border_style(th.dim()), area);
    }

    f.render_widget(Paragraph::new(header(m, th, &plan)), plan.head);

    if let Some(area) = plan.list {
        draw_list(f, m, th, area, plan.rows);
    }
    if let Some(area) = plan.pane {
        panes::draw(f, m, th, ui, area, plan.pane_borders());
    }

    // Footer: a notice (when there is one, or always on a roomy screen), then the keys.
    let (note, keys) = if plan.foot.height >= 2 {
        let [n, k] =
            Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).areas(plan.foot);
        (Some(n), k)
    } else {
        (None, plan.foot)
    };
    if let (Some(n), Some(note)) = (&m.notice, note) {
        let style = match n.level {
            Level::Info => th.accent(),
            Level::Ok => th.color(Color::Green),
            Level::Err => th.color(Color::Red),
        };
        f.render_widget(Paragraph::new(Line::styled(n.text.as_str(), style)), note);
    }
    let scan_label = if m.scan_new > 0 {
        format!("add device ★{}", m.scan_new)
    } else {
        "add device".to_owned()
    };
    let line = footer_keys(m, th, scan_label.as_str(), keys.width as usize);
    f.render_widget(Paragraph::new(line), keys);

    if m.help {
        draw_help(f, th);
    }
    if let Some(row) = m.menu {
        draw_menu(f, m, th, row);
    }
    if let Some(ask) = &m.ask {
        draw_ask(f, th, ask);
    }
}

fn draw_too_small(f: &mut Frame<'_>, th: &Theme, area: Rect) {
    let lines = vec![
        Line::styled("Terminal too small", th.bold()),
        Line::styled(
            format!(
                "{}x{}, needs {}x{}",
                area.width,
                area.height,
                layout::MIN_WIDTH,
                layout::MIN_HEIGHT
            ),
            th.dim(),
        ),
    ];
    f.render_widget(centered(lines, area), area);
}

/// The key list popup.
fn draw_help(f: &mut Frame<'_>, th: &Theme) {
    const KEYS: &[(&str, &str)] = &[
        ("↑↓ j k", "navigate"),
        ("⏎", "show the screen"),
        ("a", "actions: screen, home, volume..."),
        ("s", "embedded shell"),
        ("l", "device log"),
        ("S", "full-screen shell"),
        ("v", "scrcpy window"),
        ("c n", "connect, add device"),
        ("N", "notifications (hide, filter)"),
        ("A", "apps (manage, install APK)"),
        ("P", "screenshot"),
        ("tab i", "next tab, info"),
        ("/", "filter"),
        ("q", "quit"),
        ("Alt+Shift+Q", "quit from anywhere"),
    ];
    const PANE: &[(&str, &str)] = &[
        ("^] F12", "back to the list"),
        ("Esc Esc", "back (screen, shell)"),
        ("Alt+H B", "home, back"),
        ("Alt+P M", "power, mute"),
        ("Alt+↑ ↓", "volume up, down"),
        ("F1 F2 F4-F7", "home back power vol+ vol- mute"),
    ];
    let area = f.area();
    let rect = layout::popup(area, 52, (KEYS.len() + PANE.len() + 4) as u16);
    f.render_widget(ratatui::widgets::Clear, rect);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(th.accent())
        .padding(Padding::new(1, 1, 0, 0))
        .title(Span::styled(" Keys · any key closes ", th.accent()));
    let inner = block.inner(rect);
    f.render_widget(block, rect);
    let row = |(k, v): &(&str, &str)| {
        Line::from(vec![
            Span::styled(format!("{k:<12}"), th.accent()),
            Span::styled((*v).to_owned(), th.dim()),
        ])
    };
    let mut lines: Vec<Line> = KEYS.iter().map(row).collect();
    lines.push(Line::styled("In a pane", th.bold()));
    lines.extend(PANE.iter().map(row));
    f.render_widget(Paragraph::new(lines), inner);
}

/// The action menu (`a`) of the selected device.
fn draw_menu(f: &mut Frame<'_>, m: &Model, th: &Theme, row: usize) {
    let Some(d) = m.selected_device() else {
        return;
    };
    let items = menu_items(d);
    let gaps = items.iter().filter(|it| it.gap).count();
    let area = f.area();
    let rect = layout::popup(area, 34, (items.len() + gaps + 2) as u16);
    f.render_widget(ratatui::widgets::Clear, rect);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(th.accent())
        .padding(Padding::new(1, 1, 0, 0))
        .title(Span::styled(
            format!(" {} · ⏎ runs, esc closes ", d.label),
            th.accent(),
        ));
    let inner = block.inner(rect);
    f.render_widget(block, rect);
    let mut lines: Vec<Line> = Vec::new();
    let mut selected_line = 0;
    for (i, it) in items.iter().enumerate() {
        if it.gap && i > 0 {
            lines.push(Line::raw(""));
        }
        let line = Line::from(vec![
            Span::styled(format!("{:<3}", it.hotkey), th.accent()),
            Span::raw(it.label),
        ]);
        if i == row {
            selected_line = lines.len();
            lines.push(line.style(th.selected()));
        } else {
            lines.push(line);
        }
    }
    let offset = (selected_line + 1).saturating_sub(inner.height as usize);
    let shown: Vec<Line> = lines.into_iter().skip(offset).collect();
    f.render_widget(Paragraph::new(shown), inner);
}

/// The confirmation dialog.
fn draw_ask(f: &mut Frame<'_>, th: &Theme, ask: &Ask) {
    let area = f.area();
    let pad = layout::dialog_padding(area);
    let rect = layout::popup(area, 52, if pad.top > 0 { 7 } else { 6 });
    f.render_widget(ratatui::widgets::Clear, rect);
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(th.accent())
        .padding(pad)
        .title(Span::styled(
            th.st.with_icon(Glyph::Lock, " Confirm "),
            th.accent(),
        ));
    let inner = block.inner(rect);
    f.render_widget(block, rect);
    let lines = vec![
        Line::from(match ask.action {
            Action::Press(key) if key.wakes => vec![
                Span::raw("Turn on "),
                Span::styled(ask.label.as_str(), th.bold()),
                Span::raw("?"),
            ],
            Action::Unlock => vec![
                Span::raw("Unlock "),
                Span::styled(ask.label.as_str(), th.bold()),
                Span::raw("?"),
            ],
            _ => vec![
                Span::raw("Connect to "),
                Span::styled(ask.label.as_str(), th.bold()),
                Span::raw("?"),
            ],
        }),
        Line::raw(""),
        hints(th, &[("y", "yes"), ("n", "no")]),
    ];
    f.render_widget(
        Paragraph::new(lines).wrap(ratatui::widgets::Wrap { trim: false }),
        inner,
    );
}

/// The filter box and the device rows.
fn draw_list(f: &mut Frame<'_>, m: &Model, th: &Theme, area: Rect, style: Rows) {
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
                if group.is_some() && style != Rows::One {
                    lines.push(Line::raw(""));
                }
                let title = match &d.server {
                    None => "LOCAL".to_owned(),
                    Some(n) => format!("VIA {}", n.to_uppercase()),
                };
                lines.push(Line::styled(
                    format!("{}{title}", if style == Rows::One { " " } else { "  " }),
                    th.dim().add_modifier(Modifier::BOLD),
                ));
                group = Some(&d.server);
            }
            let local = m.serials.get(i).and_then(|s| s.as_deref());
            let selected = pos == m.selected;
            lines.extend(device_lines(th, d, local, selected, w, style));
            if selected {
                sel_end = lines.len();
            }
            if style == Rows::Full {
                lines.push(Line::raw(""));
            }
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
            160,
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
            "↑↓ navigate · ⏎ screen · a actions · s shell · l log · S full shell · v scrcpy · c connect · n add device · A apps · tab tabs · / filter · q quit",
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
    fn rooted_devices_carry_a_badge() {
        let mut m = model();
        assert!(!render(&m, Style::plain(), 160, 20).contains("root"));
        m.devices[0].rooted = Some(true);
        let out = render(&m, Style::plain(), 160, 20);
        assert!(out.contains("root"), "{out}");
    }

    #[test]
    fn new_scan_findings_mark_the_scan_key() {
        let mut m = model();
        assert!(!render(&m, Style::plain(), 160, 20).contains('★'));
        m.scan_new = 2;
        let out = render(&m, Style::plain(), 160, 20);
        assert!(out.contains("n add device ★2"), "{out}");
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
        let out = render(&m, plain, 170, 26);
        assert!(
            out.contains("click tap · drag swipe · wheel scroll"),
            "{out}"
        );
        assert!(
            out.contains("Alt+Shift+Q quit · ^]/Esc Esc back to list"),
            "{out}"
        );
        m.tab = Tab::Shell;
        assert!(render(&m, plain, 170, 26).contains("shift+pgup/pgdn scrollback"));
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

    fn many() -> Model {
        let mut m = model();
        for i in 0..6 {
            m.devices.push(view(
                &format!("a-very-long-device-name-{i}"),
                "device",
                Some("tcp"),
                None,
            ));
        }
        m
    }

    #[test]
    fn renders_at_every_size_without_panicking() {
        let styles = [
            Style::plain(),
            Style {
                color: true,
                icons: true,
            },
        ];
        for st in styles {
            for (w, h) in [
                (1, 1),
                (20, 8),
                (23, 30),
                (24, 8),
                (40, 20),
                (40, 50),
                (45, 60),
                (60, 20),
                (79, 31),
                (80, 15),
                (90, 25),
                (140, 40),
                (200, 12),
            ] {
                for focus in [Focus::List, Focus::Pane] {
                    for tab in Tab::ALL {
                        for (filtering, ask, help) in [
                            (false, false, false),
                            (true, true, false),
                            (false, false, true),
                        ] {
                            let mut m = many();
                            m.focus = focus;
                            m.tab = tab;
                            m.filtering = filtering;
                            m.help = help;
                            m.notice = Some(Notice {
                                level: Level::Ok,
                                text: "a notice that is quite a bit longer than a phone".into(),
                            });
                            if ask {
                                m.ask = Some(Ask {
                                    action: Action::OpenScreen,
                                    device: "p11".into(),
                                    label: "A device with a very long label indeed".into(),
                                });
                            }
                            render(&m, st, w, h);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn too_small_says_so() {
        let out = render(&model(), Style::plain(), 20, 8);
        assert!(out.contains("Terminal too small"), "{out}");
        let out = render(&model(), Style::plain(), 24, 7);
        assert!(out.contains("Terminal too small"), "{out}");
    }

    #[test]
    fn phone_portrait_stacks_list_over_pane() {
        let mut m = many();
        m.tab = Tab::Info;
        let out = render(&m, Style::plain(), 40, 50);
        for want in ["zf10", "p11", "mp4", "Screen", "Info", "? help", "adbhub"] {
            assert!(out.contains(want), "missing {want:?}\n{out}");
        }
        // No outer border, no overflow past 40 columns.
        assert!(!out.contains('╭'), "{out}");
        assert!(out.lines().all(|l| l.chars().count() <= 40), "{out}");
        // The pane is under the list, with the device's details.
        assert!(out.contains("serial"), "{out}");
        let list_row = out.lines().position(|l| l.contains("zf10")).unwrap();
        let pane_row = out.lines().position(|l| l.contains("serial")).unwrap();
        assert!(list_row < pane_row);
    }

    #[test]
    fn single_column_has_a_breadcrumb_and_fitting_tabs() {
        let mut m = model();
        let out = render(&m, Style::plain(), 40, 20);
        assert!(out.contains("zf10") && !out.contains("Screen"), "{out}");
        m.focus = Focus::Pane;
        m.tab = Tab::Logcat;
        let out = render(&m, Style::plain(), 40, 20);
        let first = out.lines().next().unwrap();
        assert!(first.contains("zf10") && first.contains("Logcat"), "{out}");
        assert!(out.contains("Press l to show the log"), "{out}");
        // A very narrow pane shows the active tab only.
        let out = render(&m, Style::plain(), 26, 12);
        assert!(out.contains("Logcat"), "{out}");
        assert!(out.lines().all(|l| l.chars().count() <= 26), "{out}");
    }

    #[test]
    fn landscape_phone_is_side_by_side() {
        let out = render(&model(), Style::plain(), 90, 25);
        assert!(out.contains("Screen │ Shell │ Logcat │ Info"), "{out}");
        assert!(out.contains("zf10") && out.contains("↑↓ navigate"), "{out}");
        let out = render(&model(), Style::plain(), 80, 15);
        assert!(!out.contains('╭') || out.contains("Screen"), "{out}");
        assert!(out.contains("zf10") && out.contains("Screen"), "{out}");
    }

    #[test]
    fn desktop_keeps_its_border_and_full_rows() {
        let out = render(&model(), Style::plain(), 140, 40);
        assert!(out.contains('╭') && out.contains("via gk4"), "{out}");
        assert!(out.contains("usb") && out.contains("PIXEL") || out.contains("zf10"));
    }

    #[test]
    fn help_popup_lists_the_keys_and_fits_a_phone() {
        let mut m = model();
        m.help = true;
        let out = render(&m, Style::plain(), 40, 20);
        for want in ["Alt+Shift+Q", "Esc Esc", "full-screen shell", "add device"] {
            assert!(out.contains(want), "missing {want:?}\n{out}");
        }
        // Any key closes it, and `?` opens it.
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let key = |c| KeyEvent::new(c, KeyModifiers::NONE);
        let mut m = model();
        m.handle_key(key(KeyCode::Char('?')));
        assert!(m.help);
        assert_eq!(m.handle_key(key(KeyCode::Char('q'))), Action::None);
        assert!(!m.help);
    }

    #[test]
    fn confirm_dialog_fits_a_small_screen() {
        let mut m = model();
        m.ask = Some(Ask {
            action: Action::OpenScreen,
            device: "p11".into(),
            label: "Pixel 11".into(),
        });
        let out = render(&m, Style::plain(), 40, 20);
        assert!(
            out.contains("Connect to Pixel 11?") && out.contains("y yes"),
            "{out}"
        );
    }

    fn press_key(m: &mut Model, c: char) -> Action {
        m.handle_key(crossterm::event::KeyEvent::new(
            crossterm::event::KeyCode::Char(c),
            crossterm::event::KeyModifiers::NONE,
        ))
    }

    fn pressed(name: &str) -> Action {
        Action::Press(crate::keycodes::find(name).unwrap())
    }

    #[test]
    fn the_action_menu_runs_keys_by_hotkey_and_closes() {
        let mut m = model();
        assert_eq!(press_key(&mut m, 'a'), Action::None);
        assert_eq!(m.menu, Some(0));
        assert_eq!(press_key(&mut m, 'h'), pressed("home"));
        assert_eq!(m.menu, None);
        press_key(&mut m, 'a');
        assert_eq!(press_key(&mut m, 'm'), pressed("mute"));
        press_key(&mut m, 'a');
        assert_eq!(press_key(&mut m, '+'), pressed("volume-up"));
        press_key(&mut m, 'a');
        assert_eq!(press_key(&mut m, '-'), pressed("volume-down"));
        press_key(&mut m, 'a');
        assert_eq!(press_key(&mut m, 'x'), pressed("sleep"));
        press_key(&mut m, 'a');
        assert_eq!(press_key(&mut m, 'w'), pressed("wake"));
        // Esc closes without running anything.
        press_key(&mut m, 'a');
        let esc = crossterm::event::KeyEvent::new(
            crossterm::event::KeyCode::Esc,
            crossterm::event::KeyModifiers::NONE,
        );
        assert_eq!(m.handle_key(esc), Action::None);
        assert_eq!(m.menu, None);
    }

    #[test]
    fn the_action_menu_moves_and_runs_the_selected_row() {
        let mut m = model();
        press_key(&mut m, 'a');
        press_key(&mut m, 'j');
        press_key(&mut m, 'j');
        assert_eq!(m.menu, Some(2));
        let enter = crossterm::event::KeyEvent::new(
            crossterm::event::KeyCode::Enter,
            crossterm::event::KeyModifiers::NONE,
        );
        // Screen on, screen off, home.
        assert_eq!(m.handle_key(enter), pressed("home"));
        // Up from the first row wraps to the last.
        press_key(&mut m, 'a');
        press_key(&mut m, 'k');
        assert_eq!(m.menu, Some(menu_items(&m.devices[0]).len() - 1));
    }

    #[test]
    fn the_menu_depends_on_the_device() {
        let phone = &model().devices[0];
        let labels = |d: &DeviceView| -> Vec<&'static str> {
            menu_items(d).iter().map(|i| i.label).collect()
        };
        let l = labels(phone);
        for want in [
            "Screen on",
            "Screen off",
            "Home",
            "Back",
            "Power button",
            "Volume up",
            "Volume down",
            "Mute / unmute",
            "Show volume",
            "Screenshot",
            "Connect",
        ] {
            assert!(l.contains(&want), "{want} in {l:?}");
        }
        assert!(!l.contains(&"Select (d-pad centre)"));
        assert!(!l.contains(&"Unlock"), "no PIN, no unlock");
        assert!(
            !l.contains(&"Disconnect"),
            "only a network connection disconnects"
        );
        let mut wifi = phone.clone();
        wifi.transport = Some("tcp".to_owned());
        assert!(labels(&wifi).contains(&"Disconnect"));
        wifi.online = false;
        assert!(!labels(&wifi).contains(&"Disconnect"));
        let mut unlockable = phone.clone();
        unlockable.can_unlock = true;
        assert!(labels(&unlockable).contains(&"Unlock"));
        let mut tv = phone.clone();
        tv.form_factor = "tv".into();
        let l = labels(&tv);
        assert!(l.contains(&"Select (d-pad centre)") && l.contains(&"Power button"));
        // Hotkeys are unique within a menu.
        for d in [phone, &unlockable, &tv] {
            let items = menu_items(d);
            for (i, a) in items.iter().enumerate() {
                assert!(items[i + 1..].iter().all(|b| b.hotkey != a.hotkey));
            }
        }
        // An offline device can only be connected or copied.
        let offline = &model().devices[2];
        assert_eq!(labels(offline), ["Connect", "Copy device id"]);
    }

    #[test]
    fn only_waking_keys_and_connecting_actions_ask_for_the_confirmation() {
        assert!(pressed("wake").needs_connect_confirmation());
        assert!(pressed("power").needs_connect_confirmation());
        assert!(!pressed("home").needs_connect_confirmation());
        assert!(!pressed("mute").needs_connect_confirmation());
        assert!(!Action::CopyId.needs_connect_confirmation());
        assert!(Action::OpenScreen.needs_connect_confirmation());
        assert!(Action::Unlock.needs_connect_confirmation());
    }

    #[test]
    fn the_menu_and_help_list_the_actions() {
        let mut m = model();
        m.menu = Some(1);
        let out = render(&m, Style::plain(), 80, 40);
        for want in [
            "Screen on",
            "Screen off",
            "Home",
            "Mute / unmute",
            "Volume up",
        ] {
            assert!(out.contains(want), "{want} in\n{out}");
        }
        m.menu = None;
        m.help = true;
        let out = render(&m, Style::plain(), 80, 40);
        assert!(out.contains("actions") && out.contains("Alt+H B"), "{out}");
    }

    /// `cargo test layout_dump -- --nocapture` prints the layouts for a look.
    #[test]
    fn layout_dump() {
        let st = Style {
            color: false,
            icons: true,
        };
        for (w, h, focus, tab) in [
            (40, 36, Focus::List, Tab::Info),
            (40, 24, Focus::Pane, Tab::Info),
            (60, 18, Focus::List, Tab::Screen),
            (90, 25, Focus::List, Tab::Screen),
            (150, 24, Focus::List, Tab::Screen),
        ] {
            let mut m = many();
            m.focus = focus;
            m.tab = tab;
            let out = render(&m, st, w, h);
            println!("--- {w}x{h}\n{out}");
            assert_eq!(out.lines().count(), usize::from(h));
        }
    }
}
