//! The TUI's join view (`J` in the add-device view): a one-time QR code for a
//! phone with the helper app, and the phones that joined. Pure state; `mod.rs`
//! runs the requests.

use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::layout;
use super::view::{Level, Notice, Theme, centered};
use crate::join::JoinedView;
use crate::render::joined_detail;
use crate::style::Glyph;
use crate::web::CodeReply;

/// What a key asks the event loop to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Act {
    None,
    Close,
    Reload,
    /// Create a code, for this configured device (`None`: a new device).
    Create(Option<String>),
    /// Revoke the phone with this ID.
    Remove(String),
}

#[derive(Debug)]
pub struct ShownCode {
    pub reply: CodeReply,
    qr: Vec<String>,
    until: Instant,
    /// The phones that had joined before.
    before: Vec<String>,
}

#[derive(Debug, Default)]
pub struct JoinView {
    pub phones: Option<Vec<JoinedView>>,
    pub error: Option<String>,
    pub code: Option<ShownCode>,
    /// The configured devices, for "this phone is".
    pub devices: Vec<String>,
    /// 0: a new device, else `devices[n - 1]`.
    device: usize,
    selected: usize,
    /// Asking whether to remove the selected phone.
    confirm: bool,
}

impl JoinView {
    pub fn new(devices: Vec<String>) -> Self {
        Self {
            devices,
            ..Self::default()
        }
    }

    pub fn device(&self) -> Option<&str> {
        self.device
            .checked_sub(1)
            .and_then(|i| self.devices.get(i))
            .map(String::as_str)
    }

    pub fn set_code(&mut self, reply: CodeReply) {
        match crate::qr::lines(&reply.url) {
            Ok(qr) => {
                self.code = Some(ShownCode {
                    qr,
                    until: Instant::now() + Duration::from_secs(reply.expires_in),
                    before: self.ids(),
                    reply,
                });
            }
            Err(err) => self.error = Some(format!("{err:#}")),
        }
    }

    fn ids(&self) -> Vec<String> {
        self.phones.iter().flatten().map(|p| p.id.clone()).collect()
    }

    /// Take a fresh list; the name of the phone that used the code on show.
    pub fn set_phones(&mut self, phones: Vec<JoinedView>) -> Option<String> {
        let first = self.phones.is_none();
        self.selected = self.selected.min(phones.len().saturating_sub(1));
        self.error = None;
        self.phones = Some(phones);
        if first && let Some(code) = self.code.as_mut() {
            code.before = self.phones.iter().flatten().map(|p| p.id.clone()).collect();
        }
        let before = &self.code.as_ref()?.before;
        let name = self
            .phones
            .iter()
            .flatten()
            .find(|p| !before.contains(&p.id))?
            .name
            .clone();
        self.code = None;
        Some(name)
    }

    fn phone(&self) -> Option<&JoinedView> {
        self.phones.as_ref()?.get(self.selected)
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> Act {
        if self.confirm {
            self.confirm = false;
            return match (key.code, self.phone()) {
                (KeyCode::Char('y'), Some(p)) => Act::Remove(p.id.clone()),
                _ => Act::None,
            };
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            return if key.code == KeyCode::Char('c') {
                Act::Close
            } else {
                Act::None
            };
        }
        let n = self.phones.as_ref().map_or(0, Vec::len);
        match key.code {
            KeyCode::Esc if self.code.is_some() => self.code = None,
            KeyCode::Esc | KeyCode::Char('q' | 'J') => return Act::Close,
            KeyCode::Down | KeyCode::Char('j') if n > 0 => self.selected = (self.selected + 1) % n,
            KeyCode::Up | KeyCode::Char('k') if n > 0 => {
                self.selected = (self.selected + n - 1) % n;
            }
            KeyCode::Tab | KeyCode::Right => {
                self.device = (self.device + 1) % (self.devices.len() + 1);
            }
            KeyCode::BackTab | KeyCode::Left => {
                self.device = (self.device + self.devices.len()) % (self.devices.len() + 1);
            }
            KeyCode::Enter | KeyCode::Char('n') => {
                return Act::Create(self.device().map(str::to_owned));
            }
            KeyCode::Char('d') if self.phone().is_some() => self.confirm = true,
            KeyCode::Char('r') => return Act::Reload,
            _ => {}
        }
        Act::None
    }
}

/// Draw the join view over the whole screen.
pub fn draw(f: &mut Frame<'_>, v: &JoinView, notice: Option<&Notice>, th: &Theme) {
    let (chrome, inner, foot_h) = layout::frame(f.area(), notice.is_some());
    if chrome {
        f.render_widget(layout::chrome_block().border_style(th.dim()), f.area());
    }
    let [head, body, foot] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(foot_h),
    ])
    .areas(inner);
    let w = inner.width as usize;
    f.render_widget(
        Paragraph::new(Line::styled(
            th.st.with_icon(Glyph::Phone, "join a phone"),
            th.accent().add_modifier(Modifier::BOLD),
        )),
        head,
    );

    if let Some(err) = &v.error {
        let lines = vec![
            Line::styled("The hub said no", th.color(Color::Red)),
            Line::styled(err.as_str(), th.dim()),
        ];
        f.render_widget(centered(lines, body), body);
    } else if let Some(code) = &v.code {
        let left = code.until.saturating_duration_since(Instant::now());
        let note = if left.is_zero() {
            "This code has expired: n makes a new one".to_owned()
        } else {
            format!(
                "Code {} · works once, for {}:{:02} more",
                code.reply.code,
                left.as_secs() / 60,
                left.as_secs() % 60
            )
        };
        let mut lines = Vec::new();
        let qr_w = code.qr.first().map_or(0, |l| l.chars().count());
        if !left.is_zero() && qr_w <= w && code.qr.len() + 2 <= body.height as usize {
            // Its own colors: a scanner needs dark modules on a light ground.
            let style = Style::new()
                .fg(Color::Rgb(255, 255, 255))
                .bg(Color::Rgb(0, 0, 0));
            lines.extend(
                code.qr
                    .iter()
                    .map(|l| Line::from(Span::styled(l.as_str(), style))),
            );
        } else if !left.is_zero() {
            lines.push(Line::raw("Too small for the QR code. Open on the phone:"));
        }
        lines.push(Line::raw(code.reply.url.as_str()));
        lines.push(Line::styled(note, th.dim()));
        f.render_widget(centered(lines, body), body);
    } else {
        let now = crate::scan::service::unix_now();
        let mut lines = vec![
            Line::from(vec![
                Span::styled("This phone is: ", th.dim()),
                Span::styled(v.device().unwrap_or("a new device"), th.bold()),
            ]),
            Line::raw(""),
        ];
        match v.phones.as_deref() {
            None => lines.push(Line::styled("loading", th.dim())),
            Some([]) => lines.push(Line::styled("No phone has joined yet.", th.dim())),
            Some(phones) => {
                let avail = (body.height as usize).saturating_sub(lines.len()).max(1);
                let skip = (v.selected + 1).saturating_sub(avail);
                for (i, p) in phones.iter().enumerate().skip(skip).take(avail) {
                    let dot = if p.connected {
                        th.color(Color::Green)
                    } else {
                        th.dim()
                    };
                    let line = Line::from(layout::clip_spans(
                        vec![
                            Span::raw(if i == v.selected { "> " } else { "  " }),
                            Span::styled(if p.connected { "● " } else { "○ " }, dot),
                            Span::styled(p.name.clone(), th.bold()),
                            Span::styled(format!("  {}", joined_detail(p, now)), th.dim()),
                        ],
                        w,
                    ));
                    lines.push(if i == v.selected {
                        line.style(th.selected())
                    } else {
                        line
                    });
                }
            }
        }
        f.render_widget(Paragraph::new(lines), body);
    }

    let [note, keys] = if foot.height >= 2 {
        Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).areas(foot)
    } else {
        [ratatui::layout::Rect::ZERO, foot]
    };
    if let Some(n) = notice
        && note.height > 0
    {
        let style = match n.level {
            Level::Info => th.accent(),
            Level::Ok => th.color(Color::Green),
            Level::Err => th.color(Color::Red),
        };
        f.render_widget(Paragraph::new(Line::styled(n.text.as_str(), style)), note);
    }
    let line = if v.confirm {
        let name = v.phone().map_or("", |p| p.name.as_str());
        Line::from(layout::clip_spans(
            vec![Span::styled(
                format!(
                    "Remove {name}? It can no longer connect. y removes, any other key keeps it"
                ),
                th.color(Color::Red),
            )],
            w,
        ))
    } else {
        layout::hints_fit(
            th,
            &[
                ("n", "new code", 1),
                ("tab", "which device", 2),
                ("↑↓", "navigate", 4),
                ("d", "remove", 2),
                ("r", "reload", 5),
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

    fn key(c: KeyCode) -> KeyEvent {
        KeyEvent::new(c, KeyModifiers::NONE)
    }

    fn phone(id: &str) -> JoinedView {
        JoinedView {
            id: id.into(),
            name: format!("Phone {id}"),
            model: "Pixel 5".into(),
            device: None,
            joined: 1,
            last_seen: None,
            connected: true,
            serial: None,
        }
    }

    fn reply() -> CodeReply {
        CodeReply {
            code: "ABCD-EFGH-JKLM-NPQR".into(),
            url: "https://adb.example.com/join#ABCD-EFGH-JKLM-NPQR".into(),
            expires_in: 600,
        }
    }

    fn screen(v: &JoinView, w: u16, h: u16) -> String {
        let th = Theme {
            st: crate::style::Style {
                color: true,
                icons: false,
            },
        };
        let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
        t.draw(|f| draw(f, v, None, &th)).unwrap();
        let buf = t.backend().buffer().clone();
        (0..h)
            .map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>() + "\n")
            .collect()
    }

    #[test]
    fn the_code_is_for_the_chosen_device() {
        let mut v = JoinView::new(vec!["p11".into(), "px5".into()]);
        assert_eq!(v.handle_key(key(KeyCode::Char('n'))), Act::Create(None));
        v.handle_key(key(KeyCode::Tab));
        v.handle_key(key(KeyCode::Tab));
        let want = Act::Create(Some("px5".into()));
        assert_eq!(v.handle_key(key(KeyCode::Enter)), want);
        v.handle_key(key(KeyCode::Tab));
        assert_eq!(v.device(), None);
    }

    #[test]
    fn the_code_goes_away_when_a_phone_used_it() {
        let mut v = JoinView::default();
        v.set_phones(vec![phone("a")]);
        v.set_code(reply());
        assert_eq!(v.set_phones(vec![phone("a")]), None);
        assert!(v.code.is_some());
        let joined = v.set_phones(vec![phone("a"), phone("b")]);
        assert_eq!(joined.as_deref(), Some("Phone b"));
        assert!(v.code.is_none());
    }

    #[test]
    fn removing_asks_first() {
        let mut v = JoinView::default();
        assert_eq!(v.handle_key(key(KeyCode::Char('d'))), Act::None);
        v.set_phones(vec![phone("a"), phone("b")]);
        v.handle_key(key(KeyCode::Down));
        v.handle_key(key(KeyCode::Char('d')));
        assert!(screen(&v, 80, 24).contains("Remove Phone b?"));
        assert_eq!(v.handle_key(key(KeyCode::Char('n'))), Act::None);
        v.handle_key(key(KeyCode::Char('d')));
        let want = Act::Remove("b".into());
        assert_eq!(v.handle_key(key(KeyCode::Char('y'))), want);
    }

    #[test]
    fn a_small_terminal_shows_the_link_instead_of_the_code() {
        let mut v = JoinView::default();
        v.set_code(reply());
        let big = screen(&v, 80, 24);
        assert!(big.contains('▀') && big.contains("/join#ABCD"));
        let small = screen(&v, 60, 10);
        assert!(!small.contains('▀') && small.contains("/join#ABCD"));
        for (w, h) in [(1, 1), (10, 3), (30, 8), (200, 60)] {
            screen(&v, w, h);
        }
    }
}
