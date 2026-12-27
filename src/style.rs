//! Colors and Nerd Font icons for the CLI and the TUI.
//!
//! A tiny ANSI helper (no color crate): [`Style`] says whether to color and whether
//! to show icons; [`pad`] pads on the visible width so escape codes do not break
//! column alignment. JSON output never goes through here.

use std::io::IsTerminal;
use std::sync::OnceLock;

use clap::ValueEnum;

/// `--color` / `--icons`: follow the terminal, or force on or off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Mode {
    Auto,
    Always,
    Never,
}

/// Whether to color and whether to show icons on one output stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Style {
    pub color: bool,
    pub icons: bool,
}

/// Colors by meaning, not by hue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Paint {
    Red,
    Green,
    Yellow,
    Cyan,
    Blue,
    Magenta,
    /// Bold magenta: fatal log lines.
    BoldMagenta,
    Gray,
    Bold,
    Dim,
}

impl Paint {
    fn code(self) -> &'static str {
        match self {
            Self::Red => "31",
            Self::Green => "32",
            Self::Yellow => "33",
            Self::Blue => "34",
            Self::Cyan => "36",
            Self::Magenta => "35",
            Self::BoldMagenta => "1;35",
            Self::Gray => "90",
            Self::Bold => "1",
            Self::Dim => "2",
        }
    }
}

/// Icons, as Nerd Fonts v3 Material Design glyphs. The name of each is in a comment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Glyph {
    /// nf-md-android
    App,
    /// nf-md-usb
    Usb,
    /// nf-md-wifi
    Wifi,
    /// nf-md-lan_connect
    Tunnel,
    /// nf-md-close_network
    Offline,
    /// nf-md-cellphone
    Phone,
    /// nf-md-tablet
    Tablet,
    /// nf-md-television
    Tv,
    /// nf-md-shield_check (this host's key is accepted)
    Authorized,
    /// nf-md-lan (a cluster node)
    Node,
    /// nf-md-lan_connect (a relay on this host)
    Link,
    /// nf-md-lock (asks before connecting)
    Lock,
    /// nf-md-network (proxy port)
    Port,
    /// A status dot, colored by the caller.
    Dot,
    /// nf-md-radar (a network scan)
    Scan,
    /// nf-md-star (new)
    New,
    /// nf-md-key (needs authorization)
    Auth,
    /// nf-md-check (known)
    Known,
    /// nf-md-eye_off (dismissed)
    Hidden,
    /// nf-md-link_variant (pair)
    Pair,
    /// nf-md-bug (a crash in the log)
    Bug,
    /// nf-md-vibrate
    Vibrate,
    /// nf-md-pound (a rooted device: the root prompt)
    Root,
}

impl Glyph {
    pub fn icon(self) -> &'static str {
        match self {
            Self::App => "\u{f0032}",
            Self::Usb => "\u{f0553}",
            Self::Wifi => "\u{f05a9}",
            Self::Tunnel | Self::Link => "\u{f0318}",
            Self::Offline => "\u{f015b}",
            Self::Phone => "\u{f011c}",
            Self::Tablet => "\u{f04f6}",
            Self::Tv => "\u{f0502}",
            Self::Authorized => "\u{f0565}",
            Self::Node => "\u{f0317}",
            Self::Lock => "\u{f033e}",
            Self::Port => "\u{f06f3}",
            Self::Dot => "\u{25cf}",
            Self::Scan => "\u{f0437}",
            Self::New => "\u{f04ce}",
            Self::Auth => "\u{f0306}",
            Self::Known => "\u{f012c}",
            Self::Hidden => "\u{f0209}",
            Self::Pair => "\u{f0339}",
            Self::Bug => "\u{f00e4}",
            Self::Vibrate => "\u{f0566}",
            Self::Root => "\u{f0423}",
        }
    }
}

/// Whether a stream gets colors/icons. Pure: `tty` is whether it is a terminal,
/// `no_color` whether `NO_COLOR` is set (and not empty).
pub fn resolve(color: Mode, icons: Mode, tty: bool, no_color: bool) -> Style {
    let auto = tty && !no_color;
    let pick = |mode| match mode {
        Mode::Always => true,
        Mode::Never => false,
        Mode::Auto => auto,
    };
    Style {
        color: pick(color),
        icons: pick(icons),
    }
}

fn no_color_env() -> bool {
    std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty())
}

impl Style {
    pub fn detect(color: Mode, icons: Mode, tty: bool) -> Self {
        resolve(color, icons, tty, no_color_env())
    }

    pub fn plain() -> Self {
        Self {
            color: false,
            icons: false,
        }
    }

    /// The style of stdout / stderr.
    pub fn for_stdout(color: Mode, icons: Mode) -> Self {
        Self::detect(color, icons, std::io::stdout().is_terminal())
    }

    pub fn for_stderr(color: Mode, icons: Mode) -> Self {
        Self::detect(color, icons, std::io::stderr().is_terminal())
    }

    pub fn paint(&self, paint: Paint, text: &str) -> String {
        if self.color && !text.is_empty() {
            format!("\x1b[{}m{text}\x1b[0m", paint.code())
        } else {
            text.to_owned()
        }
    }

    /// The icon, or nothing when icons are off.
    pub fn icon(&self, glyph: Glyph) -> &'static str {
        if self.icons { glyph.icon() } else { "" }
    }

    /// `icon text` (just `text` without icons).
    pub fn with_icon(&self, glyph: Glyph, text: &str) -> String {
        match self.icon(glyph) {
            "" => text.to_owned(),
            icon => format!("{icon} {text}"),
        }
    }
}

/// The color of a device state: green usable, red offline, yellow needs the user.
pub fn state_paint(state: &str) -> Paint {
    match state {
        "device" | "online" => Paint::Green,
        "offline" => Paint::Red,
        "unauthorized" | "authorizing" | "connecting" => Paint::Yellow,
        _ => Paint::Dim,
    }
}

/// The width of `s` on screen: escape sequences count for nothing, every other
/// character (a Nerd Font glyph too) for one cell.
pub fn visible_width(s: &str) -> usize {
    let mut width = 0;
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            // CSI: ESC [ ... final byte in @..~
            if chars.next() == Some('[') {
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
        } else {
            width += 1;
        }
    }
    width
}

/// `s` padded with spaces to `width` visible cells.
pub fn pad(s: &str, width: usize) -> String {
    let w = visible_width(s);
    format!("{s}{}", " ".repeat(width.saturating_sub(w)))
}

// ---- status lines on stderr -------------------------------------------------

static STDERR: OnceLock<Style> = OnceLock::new();

/// Set the style of stderr status lines (once, at startup).
pub fn init_stderr(style: Style) {
    let _ = STDERR.set(style);
}

fn stderr_style() -> Style {
    STDERR.get().copied().unwrap_or_else(Style::plain)
}

/// The text of a status line (pure, for tests): `adbhub: text`, painted.
pub fn status_line(style: &Style, paint: Paint, text: &str) -> String {
    format!(
        "{} {}",
        style.paint(Paint::Dim, "adbhub:"),
        style.paint(paint, text)
    )
}

pub fn success(text: &str) {
    eprintln!("{}", status_line(&stderr_style(), Paint::Green, text));
}

pub fn warn(text: &str) {
    eprintln!("{}", status_line(&stderr_style(), Paint::Yellow, text));
}

pub fn error(text: &str) {
    eprintln!("{}", status_line(&stderr_style(), Paint::Red, text));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visible_width_ignores_escape_codes() {
        let s = Style {
            color: true,
            icons: true,
        };
        let painted = s.paint(Paint::Green, "device");
        assert_ne!(painted, "device");
        assert_eq!(visible_width(&painted), 6);
        assert_eq!(
            visible_width(&s.paint(Paint::Bold, &s.with_icon(Glyph::Usb, "usb"))),
            5
        );
        assert_eq!(visible_width("plain"), 5);
    }

    #[test]
    fn pad_uses_the_visible_width() {
        let s = Style {
            color: true,
            icons: false,
        };
        let a = pad(&s.paint(Paint::Red, "ab"), 5);
        let b = pad("ab", 5);
        assert_eq!(visible_width(&a), 5);
        assert_eq!(visible_width(&b), 5);
        assert!(a.ends_with("   "));
        // Too wide: untouched.
        assert_eq!(pad("abcdef", 3), "abcdef");
    }

    #[test]
    fn color_and_icon_modes_resolve() {
        let r = |c, i, tty, no| resolve(c, i, tty, no);
        // Auto: terminal and no NO_COLOR.
        assert_eq!(
            r(Mode::Auto, Mode::Auto, true, false),
            Style {
                color: true,
                icons: true
            }
        );
        assert_eq!(r(Mode::Auto, Mode::Auto, false, false), Style::plain());
        assert_eq!(r(Mode::Auto, Mode::Auto, true, true), Style::plain());
        // Forced.
        assert_eq!(
            r(Mode::Always, Mode::Never, false, true),
            Style {
                color: true,
                icons: false
            }
        );
        assert_eq!(
            r(Mode::Never, Mode::Always, true, false),
            Style {
                color: false,
                icons: true
            }
        );
    }

    #[test]
    fn plain_style_adds_nothing() {
        let s = Style::plain();
        assert_eq!(s.paint(Paint::Red, "x"), "x");
        assert_eq!(s.icon(Glyph::Usb), "");
        assert_eq!(s.with_icon(Glyph::Usb, "usb"), "usb");
        assert_eq!(status_line(&s, Paint::Red, "boom"), "adbhub: boom");
    }

    #[test]
    fn icons_are_nerd_font_private_use_glyphs() {
        for g in [
            Glyph::App,
            Glyph::Usb,
            Glyph::Wifi,
            Glyph::Offline,
            Glyph::Phone,
            Glyph::Tablet,
            Glyph::Tv,
            Glyph::Authorized,
            Glyph::Node,
            Glyph::Link,
            Glyph::Lock,
            Glyph::Port,
            Glyph::Root,
        ] {
            let c = g.icon().chars().next().unwrap();
            // Supplementary private use area A, where the Material Design set lives.
            assert!(('\u{f0000}'..='\u{ffffd}').contains(&c), "{g:?}");
            assert_eq!(g.icon().chars().count(), 1);
        }
    }

    #[test]
    fn states_get_their_colors() {
        assert_eq!(state_paint("device"), Paint::Green);
        assert_eq!(state_paint("offline"), Paint::Red);
        assert_eq!(state_paint("unauthorized"), Paint::Yellow);
    }
}
