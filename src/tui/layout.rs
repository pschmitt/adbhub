//! Where everything goes: every breakpoint of the TUI lives here, computed once per
//! frame from the real terminal size (width and height) and passed down.
//!
//! - **Side**: list and pane side by side (width >= 80).
//! - **Stacked**: a short list over the pane, for tall and narrow terminals
//!   (width < 80, height >= 30).
//! - **Single**: list or pane full screen, whichever has the focus.
//!
//! Below 90 columns or 18 rows the outer border and its padding go away too.

use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style as Sty;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Padding};

use super::view::{Focus, Model};

/// Below this the screen only says it is too small.
pub const MIN_WIDTH: u16 = 24;
pub const MIN_HEIGHT: u16 = 8;

/// Width from which the list sits beside the pane.
const SIDE_WIDTH: u16 = 80;
/// Height from which a narrow terminal stacks list and pane.
const STACK_HEIGHT: u16 = 30;
/// The outer border and padding need this much room.
const CHROME_WIDTH: u16 = 90;
const CHROME_HEIGHT: u16 = 18;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Side,
    Stacked,
    Single,
}

/// How much a device row says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rows {
    /// Name, id, transport; model, serial, node; a blank line.
    Full,
    /// The same two lines, packed.
    Short,
    /// Marker, dot, icon, name, transport.
    One,
}

#[derive(Debug, Clone)]
pub struct Plan {
    pub mode: Mode,
    /// The outer rounded border with padding.
    pub chrome: bool,
    pub head: Rect,
    pub foot: Rect,
    pub list: Option<Rect>,
    pub pane: Option<Rect>,
    pub rows: Rows,
}

pub fn too_small(area: Rect) -> bool {
    area.width < MIN_WIDTH || area.height < MIN_HEIGHT
}

/// The outer block of the roomy layout.
pub fn chrome_block() -> Block<'static> {
    Block::bordered()
        .border_type(BorderType::Rounded)
        .padding(Padding::new(2, 2, 1, 0))
}

/// Whether the screen has room for the outer border.
pub fn has_chrome(area: Rect) -> bool {
    area.width >= CHROME_WIDTH && area.height >= CHROME_HEIGHT
}

/// The content area (inside the border and padding, if any) and the height of the
/// footer: a notice line (always on a roomy screen) and a line of keys.
pub fn frame(area: Rect, notice: bool) -> (bool, Rect, u16) {
    let chrome = has_chrome(area);
    let inner = if chrome {
        chrome_block().inner(area)
    } else {
        area
    };
    let foot_h = if chrome { 2 } else { 1 + u16::from(notice) };
    (chrome, inner, foot_h)
}

impl Plan {
    pub fn new(area: Rect, m: &Model) -> Plan {
        let (chrome, inner, foot_h) = frame(area, m.notice.is_some());
        let spacer = u16::from(chrome);
        let [head, _, body, foot] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(spacer),
            Constraint::Min(1),
            Constraint::Length(foot_h),
        ])
        .areas(inner);

        let mode = if area.width >= SIDE_WIDTH {
            Mode::Side
        } else if area.height >= STACK_HEIGHT {
            Mode::Stacked
        } else {
            Mode::Single
        };
        let rows_for = |w: u16, h: u16| {
            if w < 38 {
                Rows::One
            } else if h < 12 {
                Rows::Short
            } else {
                Rows::Full
            }
        };
        let (list, pane, rows) = match mode {
            Mode::Side => {
                let min_list = if chrome { 38 } else { 30 };
                let gap = if chrome { 2 } else { 1 };
                let list_w = (inner.width * 35 / 100).clamp(min_list, 52);
                let [l, _, r] = Layout::horizontal([
                    Constraint::Length(list_w),
                    Constraint::Length(gap),
                    Constraint::Min(20),
                ])
                .areas(body);
                (Some(l), Some(r), rows_for(l.width, l.height))
            }
            Mode::Stacked => {
                let filter = u16::from(m.filtering || !m.filter.is_empty());
                let cap = if m.focus == Focus::Pane {
                    5
                } else {
                    (body.height / 3).clamp(3, 12)
                };
                let want = list_lines(m).clamp(3, cap) + filter;
                let [l, r] =
                    Layout::vertical([Constraint::Length(want), Constraint::Min(5)]).areas(body);
                (Some(l), Some(r), Rows::One)
            }
            Mode::Single if m.focus == Focus::Pane => (None, Some(body), Rows::One),
            Mode::Single => (Some(body), None, rows_for(body.width, body.height)),
        };
        Plan {
            mode,
            chrome,
            head,
            foot,
            list,
            pane,
            rows,
        }
    }

    /// Which borders the pane has: all of them beside the list, only the top (which
    /// carries the tabs) when it spans the width.
    pub fn pane_borders(&self) -> Borders {
        match self.mode {
            Mode::Side => Borders::ALL,
            _ => Borders::TOP,
        }
    }

    /// The pane's content area (what the shell's PTY must match).
    pub fn pane_inner(&self) -> Option<Rect> {
        self.pane.map(|p| {
            let b = Block::new().borders(self.pane_borders());
            b.inner(p)
        })
    }
}

/// Lines the device list needs in one-line rows: a heading per group and a row each.
fn list_lines(m: &Model) -> u16 {
    let vis = m.visible();
    let mut groups = 0;
    let mut last = None;
    for &i in &vis {
        let s = &m.devices[i].server;
        if last != Some(s) {
            groups += 1;
            last = Some(s);
        }
    }
    u16::try_from(vis.len() + groups).unwrap_or(u16::MAX)
}

/// The inner area of a popup of at most `w` x `h`, centred and clamped to `area`.
pub fn popup(area: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(area.width);
    let h = h.min(area.height);
    Rect::new(
        area.x + (area.width - w) / 2,
        area.y + (area.height - h) / 2,
        w,
        h,
    )
}

/// Padding for a dialog: roomy, or tight on a small screen.
pub fn dialog_padding(area: Rect) -> Padding {
    if area.width < 56 || area.height < 14 {
        Padding::new(1, 1, 0, 0)
    } else {
        Padding::new(2, 2, 1, 0)
    }
}

pub fn text_width(spans: &[Span<'_>]) -> usize {
    spans.iter().map(|s| s.content.chars().count()).sum()
}

/// `s` cut to `max` cells, with an ellipsis.
pub fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    if max == 0 {
        return String::new();
    }
    let mut out: String = s.chars().take(max - 1).collect();
    out.push('…');
    out
}

/// `spans` cut to `max` cells, with an ellipsis.
pub fn clip_spans<'a>(spans: Vec<Span<'a>>, max: usize) -> Vec<Span<'a>> {
    if text_width(&spans) <= max {
        return spans;
    }
    let mut out = Vec::new();
    let mut left = max.saturating_sub(1);
    let mut style = Sty::default();
    for s in spans {
        if left == 0 {
            break;
        }
        style = s.style;
        let n = s.content.chars().count();
        if n <= left {
            left -= n;
            out.push(s);
        } else {
            let cut: String = s.content.chars().take(left).collect();
            out.push(Span::styled(cut, s.style));
            left = 0;
        }
    }
    out.push(Span::styled("…", style));
    out
}

/// `text` broken into slices of at most `w` chars; the first one is `first` wide.
pub fn wrap_chars(text: &str, first: usize, w: usize) -> Vec<&str> {
    let w = w.max(1);
    let mut rows = Vec::new();
    let mut start = 0;
    let mut room = first.max(1);
    let mut n = 0;
    for (i, _) in text.char_indices() {
        if n == room {
            rows.push(&text[start..i]);
            start = i;
            room = w;
            n = 0;
        }
        n += 1;
    }
    rows.push(&text[start..]);
    rows
}

/// Key hints with a priority each (lower stays longer): the least important go until
/// the line fits `w`. The order of display is kept.
pub fn hints_fit<'a>(
    th: &super::view::Theme,
    items: &[(&'a str, &'a str, u8)],
    w: usize,
) -> Line<'a> {
    let cost = |(k, v, _): &(&str, &str, u8)| k.chars().count() + 1 + v.chars().count();
    let mut keep: Vec<bool> = vec![true; items.len()];
    loop {
        let shown: Vec<_> = items
            .iter()
            .zip(&keep)
            .filter(|(_, k)| **k)
            .map(|(i, _)| i)
            .collect();
        let total: usize =
            shown.iter().map(|i| cost(i)).sum::<usize>() + 3 * shown.len().saturating_sub(1);
        if total <= w || shown.len() <= 1 {
            break;
        }
        // Drop the highest priority number, the last of equals.
        let drop = items
            .iter()
            .enumerate()
            .filter(|(i, _)| keep[*i])
            .max_by_key(|(i, it)| (it.2, *i))
            .map(|(i, _)| i);
        match drop {
            Some(i) => keep[i] = false,
            None => break,
        }
    }
    let pairs: Vec<(&str, &str)> = items
        .iter()
        .zip(&keep)
        .filter(|(_, k)| **k)
        .map(|(i, _)| (i.0, i.1))
        .collect();
    let mut line = super::view::hints(th, &pairs);
    line.spans = clip_spans(line.spans, w);
    line
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::style::Style;
    use crate::tui::view::Theme;

    fn plan(w: u16, h: u16, focus: Focus) -> Plan {
        let m = Model {
            focus,
            ..Model::default()
        };
        Plan::new(Rect::new(0, 0, w, h), &m)
    }

    #[test]
    fn breakpoints() {
        assert_eq!(plan(140, 40, Focus::List).mode, Mode::Side);
        assert!(plan(140, 40, Focus::List).chrome);
        let p = plan(90, 25, Focus::List);
        assert_eq!((p.mode, p.chrome, p.rows), (Mode::Side, true, Rows::Full));
        let p = plan(80, 20, Focus::List);
        assert_eq!((p.mode, p.chrome, p.rows), (Mode::Side, false, Rows::One));
        assert_eq!(plan(45, 50, Focus::List).mode, Mode::Stacked);
        assert_eq!(plan(60, 20, Focus::List).mode, Mode::Single);
        let p = plan(60, 20, Focus::Pane);
        assert!(p.list.is_none() && p.pane.is_some());
        let p = plan(60, 20, Focus::List);
        assert!(p.pane.is_none() && p.list.is_some());
        assert_eq!(plan(60, 20, Focus::List).rows, Rows::Full);
        assert_eq!(plan(40, 20, Focus::List).rows, Rows::Full);
        assert_eq!(plan(37, 20, Focus::List).rows, Rows::One);
    }

    #[test]
    fn nothing_leaves_the_screen() {
        for w in 1..=150u16 {
            for h in [1u16, 7, 8, 15, 18, 29, 30, 60] {
                for focus in [Focus::List, Focus::Pane] {
                    let p = plan(w, h, focus);
                    for r in [Some(p.head), Some(p.foot), p.list, p.pane]
                        .into_iter()
                        .flatten()
                    {
                        assert!(
                            r.right() <= w && r.bottom() <= h,
                            "{w}x{h} {:?} {r:?}",
                            p.mode
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn clip_and_wrap() {
        assert_eq!(clip("abcdef", 4), "abc…");
        assert_eq!(clip("abc", 4), "abc");
        assert_eq!(clip("abc", 0), "");
        assert_eq!(wrap_chars("abcdefgh", 3, 4), vec!["abc", "defg", "h"]);
        assert_eq!(wrap_chars("", 3, 4), vec![""]);
    }

    #[test]
    fn hints_drop_the_least_important_first() {
        let th = Theme { st: Style::plain() };
        let items = [("a", "one", 0), ("b", "two", 3), ("c", "three", 1)];
        let text = |l: Line| {
            l.spans
                .iter()
                .map(|s| s.content.to_string())
                .collect::<String>()
        };
        assert_eq!(text(hints_fit(&th, &items, 100)), "a one · b two · c three");
        assert_eq!(text(hints_fit(&th, &items, 18)), "a one · c three");
        assert_eq!(text(hints_fit(&th, &items, 6)), "a one");
    }
}
