//! The TUI's notification view (`N`): a device's notifications as the hub's
//! notification manager lists them, with hide / unhide (a view setting, the
//! device keeps the notification), hidden apps and channels, the show-hidden,
//! hide-silent and hide-system filters, and dismiss with undo. The view is pure
//! state; `mod.rs` runs the requests.

use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Color, Modifier};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::layout;
use super::view::{Notice, Theme, centered, spinner};
use crate::cli::{NotifFilter, NotifRules};
use crate::notifcmd::{self, What};
use crate::notifications::{HiddenBy, Item, channel_rule};
use crate::render::ago;

/// How long a dismissal waits (for `u`) before it reaches the device.
pub const UNDO_FOR: Duration = Duration::from_secs(5);

/// What a key asks the event loop to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Act {
    None,
    Close,
    Reload,
    Hide(What),
    Unhide(What),
    /// A one-line message (nothing to do for the selection).
    Say(String),
    /// Take back the pending dismissals.
    Undo,
    /// Dismiss the selected notification (after the undo window).
    Dismiss,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    List,
    /// The hidden apps, channels and notifications, to show again.
    Rules,
}

/// A dismissal that has not reached the device yet.
#[derive(Debug, Clone)]
pub struct Pending {
    pub item: Item,
}

#[derive(Debug, Default)]
pub struct NotifView {
    pub device: String,
    pub label: String,
    pub items: Vec<Item>,
    pub rules: NotifRules,
    pub filter: NotifFilter,
    pub loaded: bool,
    pub error: Option<String>,
    pub mode: Mode,
    pub selected: usize,
    pub rule_selected: usize,
    pub tick: usize,
    /// Dismissed here, not sent to the device yet (undo restores them).
    pub pending: Vec<Pending>,
    pub send_at: Option<Instant>,
}

impl NotifView {
    pub fn new(device: &str, label: &str) -> Self {
        Self {
            device: device.to_owned(),
            label: label.to_owned(),
            ..Self::default()
        }
    }

    pub fn set(&mut self, items: Vec<Item>, rules: NotifRules) {
        let key = self.item().map(|i| i.key.clone());
        self.items = items;
        self.rules = rules;
        self.loaded = true;
        self.error = None;
        self.drop_pending_from_list();
        if let Some(i) = key.and_then(|k| self.items.iter().position(|i| i.key == k)) {
            self.selected = i;
        }
        self.clamp();
    }

    /// Items whose dismissal is pending stay out of the list until it is
    /// undone or sent.
    fn drop_pending_from_list(&mut self) {
        let pending: Vec<&str> = self.pending.iter().map(|p| p.item.key.as_str()).collect();
        self.items.retain(|i| !pending.contains(&i.key.as_str()));
    }

    pub fn clamp(&mut self) {
        self.selected = self.selected.min(self.items.len().saturating_sub(1));
        self.rule_selected = self
            .rule_selected
            .min(self.rule_list().len().saturating_sub(1));
    }

    pub fn item(&self) -> Option<&Item> {
        self.items.get(self.selected)
    }

    /// The hidden things to show again: apps, channels, then notifications.
    pub fn rule_list(&self) -> Vec<(&'static str, What)> {
        let mut out: Vec<(&'static str, What)> = Vec::new();
        out.extend(
            self.rules
                .apps
                .iter()
                .map(|a| ("app", What::App(a.clone()))),
        );
        out.extend(
            self.rules
                .channels
                .iter()
                .map(|c| ("channel", What::Channel(c.clone()))),
        );
        out.extend(
            self.rules
                .notifications
                .iter()
                .map(|k| ("notification", What::Key(k.clone()))),
        );
        out
    }

    /// Dismisses the selected notification locally; it reaches the device after
    /// `UNDO_FOR`. A later dismissal joins the batch and restarts the wait.
    pub fn dismiss_selected(&mut self, now: Instant) -> Option<String> {
        let item = self.items.get(self.selected)?.clone();
        if item.ongoing || !item.clearable {
            return None;
        }
        let title = item.title.clone();
        self.items.remove(self.selected);
        self.pending.push(Pending { item });
        self.send_at = Some(now + UNDO_FOR);
        self.clamp();
        Some(title)
    }

    /// Puts the pending dismissals back in the list; how many.
    pub fn undo(&mut self) -> usize {
        let n = self.pending.len();
        for p in self.pending.drain(..) {
            self.items.push(p.item);
        }
        self.items.sort_by_key(|i| std::cmp::Reverse(i.post_time));
        self.send_at = None;
        self.clamp();
        n
    }

    /// The pending dismissals once their time is up (or `force`d).
    pub fn take_due(&mut self, now: Instant, force: bool) -> Vec<Item> {
        if self.pending.is_empty() || !(force || self.send_at.is_some_and(|t| now >= t)) {
            return Vec::new();
        }
        self.send_at = None;
        self.pending.drain(..).map(|p| p.item).collect()
    }

    /// The summary line of the pending dismissals.
    pub fn pending_text(&self) -> Option<String> {
        match self.pending.as_slice() {
            [] => None,
            [one] => Some(format!("Dismissed {}  (u to undo)", one.item.title)),
            many => Some(format!(
                "Dismissed {} notifications  (u to undo)",
                many.len()
            )),
        }
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> Act {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') if self.mode == Mode::Rules => {
                self.mode = Mode::List;
                return Act::None;
            }
            KeyCode::Esc | KeyCode::Char('q') => return Act::Close,
            KeyCode::Char('r') => return Act::Reload,
            KeyCode::Char('u') => return Act::Undo,
            KeyCode::Char('m') => {
                self.mode = if self.mode == Mode::Rules {
                    Mode::List
                } else {
                    Mode::Rules
                };
                return Act::None;
            }
            KeyCode::Char('H') => {
                self.filter.show_hidden = !self.filter.show_hidden;
                return Act::Reload;
            }
            KeyCode::Char('S') => {
                self.filter.hide_silent = !self.filter.hide_silent;
                return Act::Reload;
            }
            KeyCode::Char('Y') => {
                self.filter.hide_system = !self.filter.hide_system;
                return Act::Reload;
            }
            _ => {}
        }
        let (len, sel) = match self.mode {
            Mode::List => (self.items.len(), &mut self.selected),
            Mode::Rules => (self.rule_list().len(), &mut self.rule_selected),
        };
        match key.code {
            KeyCode::Down | KeyCode::Char('j') if len > 0 => *sel = (*sel + 1) % len,
            KeyCode::Up | KeyCode::Char('k') if len > 0 => *sel = (*sel + len - 1) % len,
            KeyCode::Char('g') | KeyCode::Home => *sel = 0,
            KeyCode::Char('G') | KeyCode::End => *sel = len.saturating_sub(1),
            _ => {}
        }
        if ctrl {
            return Act::None;
        }
        if self.mode == Mode::Rules {
            return match key.code {
                KeyCode::Enter | KeyCode::Char('x' | 'h') => self
                    .rule_list()
                    .get(self.rule_selected)
                    .map_or(Act::None, |(_, w)| Act::Unhide(w.clone())),
                _ => Act::None,
            };
        }
        let Some(item) = self.item().cloned() else {
            return Act::None;
        };
        match key.code {
            // Hide the notification; on a hidden one, show it again (what hid it).
            KeyCode::Char('h') => match item.hidden_by {
                None => Act::Hide(What::Key(item.key)),
                Some(HiddenBy::Notification) => Act::Unhide(What::Key(item.key)),
                Some(HiddenBy::App) => Act::Unhide(What::App(item.pkg)),
                Some(HiddenBy::Channel) => item.channel.map_or(Act::None, |c| {
                    Act::Unhide(What::Channel(channel_rule(&item.pkg, &c)))
                }),
            },
            KeyCode::Char('a') => {
                if item.hidden_by == Some(HiddenBy::App) {
                    Act::Unhide(What::App(item.pkg))
                } else {
                    Act::Hide(What::App(item.pkg))
                }
            }
            KeyCode::Char('c') => match item.channel {
                None => Act::Say("this notification has no channel".to_owned()),
                Some(c) if item.hidden_by == Some(HiddenBy::Channel) => {
                    Act::Unhide(What::Channel(channel_rule(&item.pkg, &c)))
                }
                Some(c) => Act::Hide(What::Channel(channel_rule(&item.pkg, &c))),
            },
            KeyCode::Char('d') | KeyCode::Delete => {
                if item.ongoing || !item.clearable {
                    Act::Say(format!(
                        "{} can't be dismissed (ongoing): h hides it instead",
                        item.title
                    ))
                } else {
                    Act::Dismiss
                }
            }
            _ => Act::None,
        }
    }
}

fn flag_text(i: &Item) -> String {
    let flags = notifcmd::flags(i);
    if flags.is_empty() {
        String::new()
    } else {
        format!(" [{}]", flags.join(", "))
    }
}

/// The filters on show: `H hidden`, `S silent`, `Y system`, lit when on.
fn filter_spans<'a>(v: &NotifView, th: &Theme) -> Vec<Span<'a>> {
    let on = |b: bool| if b { th.accent() } else { th.dim() };
    vec![
        Span::styled("H show hidden", on(v.filter.show_hidden)),
        Span::styled(" · ", th.dim()),
        Span::styled("S hide silent", on(v.filter.hide_silent)),
        Span::styled(" · ", th.dim()),
        Span::styled("Y hide system", on(v.filter.hide_system)),
    ]
}

/// Draw the notification view over the whole screen.
pub fn draw(f: &mut Frame<'_>, v: &NotifView, notice: Option<&Notice>, th: &Theme) {
    let (chrome, inner, foot_h) =
        layout::frame(f.area(), notice.is_some() || !v.pending.is_empty());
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

    f.render_widget(
        Paragraph::new(Line::styled(
            format!("Notifications · {}", v.label),
            th.accent().add_modifier(Modifier::BOLD),
        )),
        head,
    );
    f.render_widget(
        Paragraph::new(Line::from(layout::clip_spans(filter_spans(v, th), w))),
        status,
    );

    if let Some(err) = &v.error {
        let lines = vec![
            Line::styled(
                "Cannot load the notifications",
                th.color(Color::Red).add_modifier(Modifier::BOLD),
            ),
            Line::styled(err.as_str(), th.dim()),
        ];
        f.render_widget(centered(lines, body), body);
    } else if !v.loaded {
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
    } else if v.mode == Mode::Rules {
        let rules = v.rule_list();
        if rules.is_empty() {
            f.render_widget(
                centered(vec![Line::styled("Nothing is hidden", th.bold())], body),
                body,
            );
        } else {
            let lines: Vec<Line> = rules
                .iter()
                .enumerate()
                .map(|(i, (kind, what))| {
                    let value = match what {
                        What::Key(v) | What::App(v) | What::Channel(v) => v.as_str(),
                    };
                    let line = Line::from(layout::clip_spans(
                        vec![
                            Span::raw(if i == v.rule_selected { "▌ " } else { "  " }),
                            Span::styled(format!("{kind:<13}"), th.dim()),
                            Span::raw(value.to_owned()),
                        ],
                        w,
                    ));
                    if i == v.rule_selected {
                        line.style(th.selected())
                    } else {
                        line
                    }
                })
                .collect();
            f.render_widget(Paragraph::new(lines), body);
        }
    } else if v.items.is_empty() {
        let lines = vec![
            Line::styled("No notifications", th.bold()),
            Line::styled("H shows the hidden ones, m lists what is hidden.", th.dim()),
        ];
        f.render_widget(centered(lines, body), body);
    } else {
        let now = crate::scan::service::unix_now();
        let rows = body.height as usize;
        let start = v.selected.saturating_sub(rows.saturating_sub(1));
        let lines: Vec<Line> = v
            .items
            .iter()
            .enumerate()
            .skip(start)
            .take(rows)
            .map(|(i, it)| {
                let when = ago(now, u64::try_from(it.post_time / 1000).unwrap_or(0));
                let app = crate::apps::friendly_label_from_package(&it.pkg);
                let dim = if it.hidden { th.dim() } else { th.bold() };
                let line = Line::from(layout::clip_spans(
                    vec![
                        Span::raw(if i == v.selected { "▌ " } else { "  " }),
                        Span::styled(format!("{when:<9}"), th.dim()),
                        Span::styled(format!("{app} "), dim),
                        Span::raw(it.title.clone()),
                        Span::styled(flag_text(it), th.dim()),
                    ],
                    w,
                ));
                if i == v.selected {
                    line.style(th.selected())
                } else {
                    line
                }
            })
            .collect();
        f.render_widget(Paragraph::new(lines), body);
    }

    // Footer: the undo line or a notice, then the keys.
    let (note, keys) = if foot.height >= 2 {
        let [n, k] = Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).areas(foot);
        (Some(n), k)
    } else {
        (None, foot)
    };
    if let Some(note) = note {
        if let Some(text) = v.pending_text() {
            f.render_widget(Paragraph::new(Line::styled(text, th.accent())), note);
        } else if let Some(n) = notice {
            let style = match n.level {
                super::view::Level::Info => th.accent(),
                super::view::Level::Ok => th.color(Color::Green),
                super::view::Level::Err => th.color(Color::Red),
            };
            f.render_widget(Paragraph::new(Line::styled(n.text.as_str(), style)), note);
        }
    }
    let line = if v.mode == Mode::Rules {
        layout::hints_fit(
            th,
            &[
                ("↑↓", "navigate", 1),
                ("⏎", "show again", 0),
                ("m", "back", 0),
            ],
            keys.width as usize,
        )
    } else {
        layout::hints_fit(
            th,
            &[
                ("↑↓", "navigate", 2),
                ("h", "hide", 0),
                ("a", "hide app", 1),
                ("c", "hide channel", 3),
                ("d", "dismiss", 2),
                ("u", "undo", 4),
                ("H S Y", "filters", 1),
                ("m", "hidden list", 3),
                ("r", "reload", 5),
                ("esc", "back", 0),
            ],
            keys.width as usize,
        )
    };
    f.render_widget(Paragraph::new(line), keys);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyEvent;

    fn item(key: &str, pkg: &str, t: i64) -> Item {
        Item {
            key: key.into(),
            pkg: pkg.into(),
            title: format!("title {key}"),
            text: String::new(),
            post_time: t,
            ongoing: false,
            clearable: true,
            importance: Some(3),
            channel: Some("chat".into()),
            silent: false,
            system: false,
            hidden: false,
            hidden_by: None,
        }
    }

    fn key(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
    }

    fn view() -> NotifView {
        let mut v = NotifView::new("p11", "Pixel");
        v.set(
            vec![item("a", "x.mail", 30), item("b", "x.chat", 20)],
            NotifRules::default(),
        );
        v
    }

    #[test]
    fn keys_hide_and_unhide_by_what_hid_it() {
        let mut v = view();
        assert_eq!(v.handle_key(key('h')), Act::Hide(What::Key("a".into())));
        assert_eq!(
            v.handle_key(key('a')),
            Act::Hide(What::App("x.mail".into()))
        );
        assert_eq!(
            v.handle_key(key('c')),
            Act::Hide(What::Channel("x.mail:chat".into()))
        );
        v.items[0].hidden = true;
        v.items[0].hidden_by = Some(HiddenBy::App);
        assert_eq!(
            v.handle_key(key('h')),
            Act::Unhide(What::App("x.mail".into()))
        );
        v.items[0].hidden_by = Some(HiddenBy::Channel);
        assert_eq!(
            v.handle_key(key('h')),
            Act::Unhide(What::Channel("x.mail:chat".into()))
        );
        v.items[0].hidden_by = Some(HiddenBy::Notification);
        assert_eq!(v.handle_key(key('h')), Act::Unhide(What::Key("a".into())));
        v.items[0].channel = None;
        assert!(matches!(v.handle_key(key('c')), Act::Say(_)));
    }

    #[test]
    fn filters_toggle_and_reload() {
        let mut v = view();
        assert_eq!(v.handle_key(key('H')), Act::Reload);
        assert_eq!(v.handle_key(key('S')), Act::Reload);
        assert_eq!(v.handle_key(key('Y')), Act::Reload);
        assert!(v.filter.show_hidden && v.filter.hide_silent && v.filter.hide_system);
        v.handle_key(key('H'));
        assert!(!v.filter.show_hidden);
    }

    #[test]
    fn dismissals_wait_for_undo_and_batch() {
        let mut v = view();
        let t0 = Instant::now();
        assert_eq!(v.dismiss_selected(t0).as_deref(), Some("title a"));
        assert_eq!(v.items.len(), 1);
        assert_eq!(v.pending_text().unwrap(), "Dismissed title a  (u to undo)");
        v.dismiss_selected(t0 + Duration::from_secs(2));
        assert_eq!(
            v.pending_text().unwrap(),
            "Dismissed 2 notifications  (u to undo)"
        );
        // The wait restarts with each dismissal.
        assert!(v.take_due(t0 + Duration::from_secs(6), false).is_empty());
        assert_eq!(v.undo(), 2);
        assert_eq!(v.items.len(), 2);
        assert_eq!(v.items[0].key, "a");
        assert!(v.pending.is_empty());
        v.dismiss_selected(t0);
        let due = v.take_due(t0 + UNDO_FOR, false);
        assert_eq!(due.len(), 1);
        assert!(v.pending.is_empty());
        // A reload meanwhile does not bring a pending item back.
        v.dismiss_selected(t0);
        let dismissed = v.pending[0].item.key.clone();
        v.set(
            vec![item("a", "x.mail", 30), item("b", "x.chat", 20)],
            NotifRules::default(),
        );
        assert!(v.items.iter().all(|i| i.key != dismissed));
        assert_eq!(v.take_due(t0, true).len(), 1);
    }

    #[test]
    fn ongoing_notifications_cannot_be_dismissed() {
        let mut v = view();
        v.items[0].ongoing = true;
        assert!(v.dismiss_selected(Instant::now()).is_none());
        assert!(matches!(v.handle_key(key('d')), Act::Say(s) if s.contains("h hides it")));
    }

    #[test]
    fn the_rules_list_unhides() {
        let mut v = view();
        v.rules = NotifRules {
            apps: vec!["g.ms".into()],
            channels: vec!["a.b:promo".into()],
            notifications: vec!["k".into()],
            ..NotifRules::default()
        };
        v.handle_key(key('m'));
        assert_eq!(v.mode, Mode::Rules);
        assert_eq!(
            v.handle_key(key('x')),
            Act::Unhide(What::App("g.ms".into()))
        );
        v.handle_key(key('j'));
        assert_eq!(
            v.handle_key(key('x')),
            Act::Unhide(What::Channel("a.b:promo".into()))
        );
        assert_eq!(v.handle_key(key('q')), Act::None);
        assert_eq!(v.mode, Mode::List);
        assert_eq!(v.handle_key(key('q')), Act::Close);
    }
}
