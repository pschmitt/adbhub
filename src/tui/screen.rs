//! The screen pane's pure parts: fitting the frame into the pane, mapping mouse
//! positions to device pixels, and turning keys, mouse gestures and text into the
//! `input` commands that run on the device.

use std::time::Duration;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;

/// The cells inside `area` an image of `img` pixels covers when scaled to fit and
/// centered; `cell` is the size of a terminal cell in pixels.
pub fn fit_rect(area: Rect, img: (u32, u32), cell: (u16, u16)) -> Rect {
    let (iw, ih) = (f64::from(img.0.max(1)), f64::from(img.1.max(1)));
    let (cw, ch) = (f64::from(cell.0.max(1)), f64::from(cell.1.max(1)));
    let (pw, ph) = (f64::from(area.width) * cw, f64::from(area.height) * ch);
    let scale = (pw / iw).min(ph / ih);
    let w = ((iw * scale / cw).round() as u16).clamp(1, area.width.max(1));
    let h = ((ih * scale / ch).round() as u16).clamp(1, area.height.max(1));
    Rect::new(
        area.x + (area.width.saturating_sub(w)) / 2,
        area.y + (area.height.saturating_sub(h)) / 2,
        w.min(area.width),
        h.min(area.height),
    )
}

/// The device pixel under the terminal cell `(col, row)`, if it is inside the fitted
/// image. `img` is the size of the latest frame, so a rotated device maps correctly.
pub fn to_device(fit: Rect, col: u16, row: u16, img: (u32, u32)) -> Option<(u32, u32)> {
    if fit.width == 0
        || fit.height == 0
        || col < fit.x
        || row < fit.y
        || col >= fit.x + fit.width
        || row >= fit.y + fit.height
    {
        return None;
    }
    let fx = (f64::from(col - fit.x) + 0.5) / f64::from(fit.width);
    let fy = (f64::from(row - fit.y) + 0.5) / f64::from(fit.height);
    Some((
        ((fx * f64::from(img.0)) as u32).min(img.0.saturating_sub(1)),
        ((fy * f64::from(img.1)) as u32).min(img.1.saturating_sub(1)),
    ))
}

/// One thing to do on the device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Input {
    Tap(u32, u32),
    Swipe(u32, u32, u32, u32, u32),
    Text(String),
    Key(u16),
}

/// Escape `text` for `input text` as typed into the device's shell. Spaces become
/// `%s`, shell-special characters get a backslash; what `input` cannot type
/// (non-ASCII, control characters) is dropped.
pub fn escape_text(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match c {
            ' ' => out.push_str("%s"),
            '%' => out.push_str("%%"),
            '\\' | '\'' | '"' | '&' | '|' | ';' | '<' | '>' | '(' | ')' | '$' | '`' | '~' | '*'
            | '?' | '!' | '#' | '^' | '{' | '}' | '[' | ']' => {
                out.push('\\');
                out.push(c);
            }
            c if c.is_ascii_graphic() => out.push(c),
            _ => {}
        }
    }
    out
}

impl Input {
    /// The line to feed the device's shell.
    pub fn command(&self) -> String {
        match self {
            Self::Tap(x, y) => format!("input tap {x} {y}"),
            Self::Swipe(x1, y1, x2, y2, ms) => format!("input swipe {x1} {y1} {x2} {y2} {ms}"),
            Self::Text(t) => format!("input text {}", escape_text(t)),
            Self::Key(code) => format!("input keyevent {code}"),
        }
    }
}

pub const KEY_HOME: u16 = 3;
pub const KEY_BACK: u16 = 4;
pub const KEY_POWER: u16 = 26;
pub const KEY_APP_SWITCH: u16 = 187;
pub const KEY_VOLUME_UP: u16 = 24;
pub const KEY_VOLUME_DOWN: u16 = 25;
pub const KEY_MUTE: u16 = 164;

/// The device shortcuts of the focused screen pane, which scrcpy's Alt convention
/// and the function keys share: Alt+H home, Alt+B back, Alt+S app switch, Alt+P
/// power, Alt+M mute, Alt+Up and Alt+Down volume, and F7 mute (Ctrl+M is Enter in
/// a terminal). They work over the video too, so the pane never types them into
/// the device. Alt+Shift+letter is left alone (Alt+Shift+Q quits).
pub fn shortcut(key: KeyEvent) -> Option<Input> {
    let m = key.modifiers;
    if m.contains(KeyModifiers::ALT) && !m.contains(KeyModifiers::SHIFT) {
        return match key.code {
            KeyCode::Char('h') => Some(Input::Key(KEY_HOME)),
            KeyCode::Char('b') => Some(Input::Key(KEY_BACK)),
            KeyCode::Char('s') => Some(Input::Key(KEY_APP_SWITCH)),
            KeyCode::Char('p') => Some(Input::Key(KEY_POWER)),
            KeyCode::Char('m') => Some(Input::Key(KEY_MUTE)),
            KeyCode::Up => Some(Input::Key(KEY_VOLUME_UP)),
            KeyCode::Down => Some(Input::Key(KEY_VOLUME_DOWN)),
            _ => None,
        };
    }
    if key.code == KeyCode::F(7) {
        return Some(Input::Key(KEY_MUTE));
    }
    None
}

/// A key pressed on the focused screen pane: Android key codes for special keys, text
/// for printable ones. Ctrl+H home, Ctrl+B back, Ctrl+S app switch, Ctrl+P power,
/// F1 home, F2 back, F3 app switch, F4 power, F5 and F6 volume up and down, F7 mute
/// (and the Alt shortcuts of [`shortcut`]).
pub fn key_input(key: KeyEvent) -> Option<Input> {
    if let Some(input) = shortcut(key) {
        return Some(input);
    }
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    Some(match key.code {
        KeyCode::Char(c) if ctrl => match c.to_ascii_lowercase() {
            'h' => Input::Key(KEY_HOME),
            'b' => Input::Key(KEY_BACK),
            's' => Input::Key(KEY_APP_SWITCH),
            'p' => Input::Key(KEY_POWER),
            _ => return None,
        },
        KeyCode::Char(c) => Input::Text(c.to_string()),
        KeyCode::Enter => Input::Key(66),
        KeyCode::Backspace => Input::Key(67),
        KeyCode::Delete => Input::Key(112),
        KeyCode::Tab => Input::Key(61),
        KeyCode::Esc => Input::Key(KEY_BACK),
        KeyCode::Up => Input::Key(19),
        KeyCode::Down => Input::Key(20),
        KeyCode::Left => Input::Key(21),
        KeyCode::Right => Input::Key(22),
        KeyCode::PageUp => Input::Key(92),
        KeyCode::PageDown => Input::Key(93),
        KeyCode::Home => Input::Key(122),
        KeyCode::End => Input::Key(123),
        KeyCode::F(1) => Input::Key(KEY_HOME),
        KeyCode::F(2) => Input::Key(KEY_BACK),
        KeyCode::F(3) => Input::Key(KEY_APP_SWITCH),
        KeyCode::F(4) => Input::Key(KEY_POWER),
        KeyCode::F(5) => Input::Key(KEY_VOLUME_UP),
        KeyCode::F(6) => Input::Key(KEY_VOLUME_DOWN),
        _ => return None,
    })
}

pub const KEY_DPAD_CENTER: u16 = 23;

/// The keys of a TV's remote on a keyboard: Enter is the d-pad centre (select),
/// Backspace and Esc are Back, Home is Home; the arrows already are the d-pad.
pub fn tv_key(key: KeyEvent) -> Option<Input> {
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        return None;
    }
    Some(Input::Key(match key.code {
        KeyCode::Enter => KEY_DPAD_CENTER,
        KeyCode::Backspace | KeyCode::Esc => KEY_BACK,
        KeyCode::Home => KEY_HOME,
        _ => return None,
    }))
}

/// Merge neighbouring `Text` inputs, so typing a word is one command.
pub fn coalesce(inputs: Vec<Input>) -> Vec<Input> {
    let mut out: Vec<Input> = Vec::new();
    for input in inputs {
        match (out.last_mut(), input) {
            (Some(Input::Text(a)), Input::Text(b)) => a.push_str(&b),
            (_, input) => out.push(input),
        }
    }
    out
}

/// Turns mouse events over the fitted image into taps, swipes and scrolls.
#[derive(Debug, Default)]
pub struct Gesture {
    down: Option<(u16, u16, std::time::Instant)>,
}

impl Gesture {
    /// The input a mouse event completes, given where the frame is drawn.
    pub fn mouse(&mut self, ev: MouseEvent, fit: Rect, img: (u32, u32)) -> Option<Input> {
        let at = |c, r| to_device(fit, c, r, img);
        match ev.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                at(ev.column, ev.row)?;
                self.down = Some((ev.column, ev.row, std::time::Instant::now()));
                None
            }
            MouseEventKind::Up(MouseButton::Left) => {
                let (c0, r0, t0) = self.down.take()?;
                let (x0, y0) = at(c0, r0)?;
                // The release may be outside the image: clamp it to the edge.
                let c1 = ev.column.clamp(fit.x, fit.x + fit.width.saturating_sub(1));
                let r1 = ev.row.clamp(fit.y, fit.y + fit.height.saturating_sub(1));
                let (x1, y1) = at(c1, r1)?;
                if (c0, r0) == (c1, r1) {
                    Some(Input::Tap(x0, y0))
                } else {
                    let ms = t0
                        .elapsed()
                        .clamp(Duration::from_millis(100), Duration::from_millis(800));
                    Some(Input::Swipe(x0, y0, x1, y1, ms.as_millis() as u32))
                }
            }
            MouseEventKind::ScrollDown | MouseEventKind::ScrollUp => {
                at(ev.column, ev.row)?;
                let (w, h) = img;
                let x = w / 2;
                // Wheel down shows what is below: the finger swipes up.
                let (from, to) = if ev.kind == MouseEventKind::ScrollDown {
                    (h * 7 / 10, h * 3 / 10)
                } else {
                    (h * 3 / 10, h * 7 / 10)
                };
                Some(Input::Swipe(x, from, x, to, 250))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyEventKind, KeyEventState};

    fn key(code: KeyCode, mods: KeyModifiers) -> KeyEvent {
        KeyEvent {
            code,
            modifiers: mods,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        }
    }

    #[test]
    fn a_tv_keyboard_is_a_remote() {
        let n = KeyModifiers::NONE;
        assert_eq!(tv_key(key(KeyCode::Enter, n)), Some(Input::Key(23)));
        assert_eq!(tv_key(key(KeyCode::Esc, n)), Some(Input::Key(KEY_BACK)));
        assert_eq!(
            tv_key(key(KeyCode::Backspace, n)),
            Some(Input::Key(KEY_BACK))
        );
        assert_eq!(tv_key(key(KeyCode::Home, n)), Some(Input::Key(KEY_HOME)));
        // The arrows and text are the usual ones.
        assert_eq!(tv_key(key(KeyCode::Up, n)), None);
        assert_eq!(key_input(key(KeyCode::Up, n)), Some(Input::Key(19)));
        assert_eq!(tv_key(key(KeyCode::Enter, KeyModifiers::CONTROL)), None);
    }

    #[test]
    fn fits_and_centers_with_letterboxing() {
        // A 1080x2400 phone in a 60x30 cell pane of 8x16 pixel cells: height bound.
        let area = Rect::new(10, 2, 60, 30);
        let fit = fit_rect(area, (1080, 2400), (8, 16));
        assert_eq!(fit.height, 30);
        assert!(fit.width < 60 && fit.x > area.x, "{fit:?}");
        assert_eq!(fit.x - area.x, (60 - fit.width) / 2);
        // The aspect ratio holds within a cell.
        let ratio = f64::from(fit.width) * 8.0 / (f64::from(fit.height) * 16.0);
        assert!((ratio - 1080.0 / 2400.0).abs() < 0.03, "{ratio}");
        // A landscape tablet in a tall narrow pane is width bound, centered vertically.
        let fit = fit_rect(Rect::new(0, 0, 40, 40), (2400, 1080), (8, 16));
        assert_eq!(fit.width, 40);
        assert!(fit.height < 40 && fit.y > 0);
    }

    #[test]
    fn maps_cells_to_device_pixels_and_rejects_letterbox() {
        let fit = Rect::new(20, 1, 10, 20);
        let img = (1000, 2000);
        assert_eq!(to_device(fit, 19, 5, img), None);
        assert_eq!(to_device(fit, 30, 5, img), None);
        assert_eq!(to_device(fit, 25, 0, img), None);
        assert_eq!(to_device(fit, 25, 21, img), None);
        // First and last cell map near the corners, the middle to the middle.
        assert_eq!(to_device(fit, 20, 1, img), Some((50, 50)));
        assert_eq!(to_device(fit, 29, 20, img), Some((950, 1950)));
        let (x, y) = to_device(fit, 25, 11, img).unwrap();
        assert!(
            (540..=560).contains(&x) && (1040..=1060).contains(&y),
            "{x} {y}"
        );
    }

    #[test]
    fn rotation_follows_the_frame_size() {
        // The same cell maps differently once the frame is landscape.
        let fit = Rect::new(0, 0, 20, 10);
        assert_eq!(to_device(fit, 10, 5, (1000, 2000)), Some((525, 1100)));
        assert_eq!(to_device(fit, 10, 5, (2000, 1000)), Some((1050, 550)));
    }

    #[test]
    fn escapes_text_for_input_text() {
        assert_eq!(escape_text("hello world"), "hello%sworld");
        assert_eq!(escape_text("a&b|c;d"), r"a\&b\|c\;d");
        assert_eq!(escape_text("100%"), "100%%");
        assert_eq!(
            escape_text("it's \"x\" $HOME `id`"),
            "it\\'s%s\\\"x\\\"%s\\$HOME%s\\`id\\`"
        );
        assert_eq!(escape_text("üñ\n\tok"), "ok");
        assert_eq!(Input::Text("a b".into()).command(), "input text a%sb");
    }

    #[test]
    fn builds_input_commands() {
        assert_eq!(Input::Tap(10, 20).command(), "input tap 10 20");
        assert_eq!(
            Input::Swipe(1, 2, 3, 4, 300).command(),
            "input swipe 1 2 3 4 300"
        );
        assert_eq!(Input::Key(66).command(), "input keyevent 66");
    }

    #[test]
    fn maps_keys() {
        let n = KeyModifiers::NONE;
        let c = KeyModifiers::CONTROL;
        assert_eq!(key_input(key(KeyCode::Enter, n)), Some(Input::Key(66)));
        assert_eq!(key_input(key(KeyCode::Backspace, n)), Some(Input::Key(67)));
        assert_eq!(key_input(key(KeyCode::Esc, n)), Some(Input::Key(KEY_BACK)));
        assert_eq!(key_input(key(KeyCode::Up, n)), Some(Input::Key(19)));
        assert_eq!(
            key_input(key(KeyCode::Char('x'), n)),
            Some(Input::Text("x".into()))
        );
        assert_eq!(
            key_input(key(KeyCode::Char('h'), c)),
            Some(Input::Key(KEY_HOME))
        );
        assert_eq!(
            key_input(key(KeyCode::Char('b'), c)),
            Some(Input::Key(KEY_BACK))
        );
        assert_eq!(
            key_input(key(KeyCode::Char('s'), c)),
            Some(Input::Key(KEY_APP_SWITCH))
        );
        assert_eq!(
            key_input(key(KeyCode::Char('p'), c)),
            Some(Input::Key(KEY_POWER))
        );
        assert_eq!(key_input(key(KeyCode::F(5), n)), Some(Input::Key(24)));
        assert_eq!(key_input(key(KeyCode::Char('z'), c)), None);
        assert_eq!(key_input(key(KeyCode::F(12), n)), None);
    }

    #[test]
    fn typed_words_become_one_command() {
        let typed = ["h", "i", " "]
            .iter()
            .map(|s| Input::Text((*s).to_owned()))
            .chain([Input::Key(66), Input::Text("x".into())])
            .collect();
        let merged = coalesce(typed);
        assert_eq!(
            merged,
            vec![
                Input::Text("hi ".into()),
                Input::Key(66),
                Input::Text("x".into())
            ]
        );
    }

    fn mouse(kind: MouseEventKind, column: u16, row: u16) -> MouseEvent {
        MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        }
    }

    #[test]
    fn click_taps_drag_swipes_and_wheel_scrolls() {
        let fit = Rect::new(10, 0, 20, 10);
        let img = (1000, 500);
        let mut g = Gesture::default();
        let left = MouseButton::Left;
        assert_eq!(
            g.mouse(mouse(MouseEventKind::Down(left), 20, 5), fit, img),
            None
        );
        assert_eq!(
            g.mouse(mouse(MouseEventKind::Up(left), 20, 5), fit, img),
            Some(Input::Tap(525, 275))
        );
        g.mouse(mouse(MouseEventKind::Down(left), 20, 8), fit, img);
        let swipe = g.mouse(mouse(MouseEventKind::Up(left), 20, 2), fit, img);
        assert!(
            matches!(swipe, Some(Input::Swipe(525, 425, 525, 125, ms)) if (100..=800).contains(&ms)),
            "{swipe:?}"
        );
        // Pressing on the letterbox does nothing, nor does the release then.
        assert_eq!(
            g.mouse(mouse(MouseEventKind::Down(left), 2, 5), fit, img),
            None
        );
        assert_eq!(
            g.mouse(mouse(MouseEventKind::Up(left), 20, 5), fit, img),
            None
        );
        assert_eq!(
            g.mouse(mouse(MouseEventKind::ScrollDown, 20, 5), fit, img),
            Some(Input::Swipe(500, 350, 500, 150, 250))
        );
        assert_eq!(
            g.mouse(mouse(MouseEventKind::ScrollUp, 20, 5), fit, img),
            Some(Input::Swipe(500, 150, 500, 350, 250))
        );
    }

    #[test]
    fn alt_and_function_keys_are_device_shortcuts() {
        let alt = |c| key(KeyCode::Char(c), KeyModifiers::ALT);
        assert_eq!(key_input(alt('h')), Some(Input::Key(KEY_HOME)));
        assert_eq!(key_input(alt('b')), Some(Input::Key(KEY_BACK)));
        assert_eq!(key_input(alt('s')), Some(Input::Key(KEY_APP_SWITCH)));
        assert_eq!(key_input(alt('p')), Some(Input::Key(KEY_POWER)));
        assert_eq!(key_input(alt('m')), Some(Input::Key(KEY_MUTE)));
        assert_eq!(
            key_input(key(KeyCode::Up, KeyModifiers::ALT)),
            Some(Input::Key(KEY_VOLUME_UP))
        );
        assert_eq!(
            key_input(key(KeyCode::Down, KeyModifiers::ALT)),
            Some(Input::Key(KEY_VOLUME_DOWN))
        );
        assert_eq!(
            key_input(key(KeyCode::F(7), KeyModifiers::NONE)),
            Some(Input::Key(KEY_MUTE))
        );
        // The Ctrl forms still work.
        let ctrl = |c| key(KeyCode::Char(c), KeyModifiers::CONTROL);
        assert_eq!(key_input(ctrl('h')), Some(Input::Key(KEY_HOME)));
        assert_eq!(KEY_MUTE, crate::keycodes::find("mute").unwrap().code);
        assert_eq!(KEY_HOME, crate::keycodes::find("home").unwrap().code);
    }

    #[test]
    fn alt_shift_chords_and_plain_letters_are_not_shortcuts() {
        // Alt+Shift+Q quits and Alt+Shift+S must not be the app switch.
        let alt_shift = KeyModifiers::ALT | KeyModifiers::SHIFT;
        assert_eq!(shortcut(key(KeyCode::Char('S'), alt_shift)), None);
        assert_eq!(shortcut(key(KeyCode::Char('q'), alt_shift)), None);
        assert_eq!(shortcut(key(KeyCode::Char('h'), KeyModifiers::NONE)), None);
        assert!(crate::tui::keys::is_force_quit(key(
            KeyCode::Char('Q'),
            alt_shift
        )));
    }
}
