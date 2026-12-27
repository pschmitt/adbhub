//! The right side of the TUI: the screen, shell and info tabs.

use std::collections::HashMap;

use console_core::viewer::{PaneOptions, Viewer};
use image::DynamicImage;
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Paragraph};
use ratatui_image::picker::Picker;
use ratatui_image::protocol::StatefulProtocol;
use ratatui_image::{Resize, StatefulImage};
use tui_term::widget::PseudoTerminal;

use super::layout;
use super::screen::fit_rect;
use super::shell::Shell;
use super::view::{Focus, Model, Tab, Theme, centered};
use crate::adb::DeviceView;
use crate::style::Glyph;

/// A frame of the device screen, ready to draw.
pub struct ScreenView {
    pub device: String,
    pub proto: Option<StatefulProtocol>,
    /// Pixels of the latest frame: this follows the rotation of the device.
    pub size: (u32, u32),
    /// Where the frame was drawn last (cells), for the mouse.
    pub fit: Rect,
    /// What to say while there is no frame.
    pub status: String,
    /// The scrcpy video (console's viewer); `None` once it failed.
    pub viewer: Option<Viewer>,
    /// Why the screencap fallback is in use instead of the video.
    pub fallback: Option<String>,
    /// Watches the device's vibrations (a terminal cannot vibrate: the pane
    /// title shows that the device does).
    pub watcher: Option<crate::vibration::Watcher>,
    /// The device is vibrating now.
    pub vibrating: bool,
}

impl ScreenView {
    pub fn new(device: &str) -> Self {
        Self {
            device: device.to_owned(),
            proto: None,
            size: (0, 0),
            fit: Rect::default(),
            status: "connecting".to_owned(),
            viewer: None,
            fallback: None,
            watcher: None,
            vibrating: false,
        }
    }
}

/// The stored last screen-on picture of a device (see `lastshot`), grayed out,
/// shown on the Screen tab while the device is offline. `proto` stays `None`
/// while it loads or when the hub has none.
#[derive(Default)]
pub struct LastShotView {
    pub proto: Option<StatefulProtocol>,
    pub size: (u32, u32),
    /// When it was taken (Unix seconds).
    pub at: u64,
}

/// What the panes show; the event loop owns and feeds it.
#[derive(Default)]
pub struct Ui {
    /// Terminal graphics (kitty, sixel, iTerm2) or half blocks, once detected.
    pub picker: Option<Picker>,
    pub screen: Option<ScreenView>,
    pub shells: HashMap<String, Shell>,
    pub logs: HashMap<String, super::logcat::LogView>,
    /// Per device: asked for already (even when there is none).
    pub lastshots: HashMap<String, LastShotView>,
}

impl Ui {
    pub fn font_size(&self) -> (u16, u16) {
        self.picker.as_ref().map_or((8, 16), |p| {
            let font = p.font_size();
            (font.width, font.height)
        })
    }

    /// Show a new frame.
    pub fn set_frame(&mut self, device: &str, img: DynamicImage) {
        let Some(picker) = self.picker.as_ref() else {
            return;
        };
        if let Some(screen) = self.screen.as_mut().filter(|s| s.device == device) {
            screen.size = (img.width(), img.height());
            screen.proto = Some(picker.new_resize_protocol(img));
        }
    }
}

impl Ui {
    /// Show the stored picture `img` of `device`, taken at `at`.
    pub fn set_lastshot(&mut self, device: &str, img: Option<(DynamicImage, u64)>) {
        let Some(picker) = self.picker.as_ref() else {
            return;
        };
        let view = self.lastshots.entry(device.to_owned()).or_default();
        if let Some((img, at)) = img {
            view.size = (img.width(), img.height());
            view.at = at;
            view.proto = Some(picker.new_resize_protocol(img.grayscale()));
        }
    }
}

/// The tab bar for a title of `w` cells: all names, then only the active one in
/// full, then only the active one.
fn tab_title<'a>(th: &Theme, active: Tab, w: usize) -> Line<'a> {
    let abbrev = |t: Tab| match t {
        Tab::Screen => "Scr",
        Tab::Shell => "Sh",
        Tab::Logcat => "Log",
        Tab::Info => "Info",
    };
    let build = |name: &dyn Fn(Tab) -> &'static str| {
        let mut titles: Vec<Span> = vec![Span::raw(" ")];
        for (i, tab) in Tab::ALL.iter().enumerate() {
            if i > 0 {
                titles.push(Span::styled(" │ ", th.dim()));
            }
            let style = if *tab == active {
                th.accent()
                    .add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
            } else {
                th.dim()
            };
            titles.push(Span::styled(name(*tab), style));
        }
        titles.push(Span::raw(" "));
        titles
    };
    let full = build(&Tab::title);
    if layout::text_width(&full) <= w {
        return Line::from(full);
    }
    let mixed = build(&|t| if t == active { t.title() } else { abbrev(t) });
    if layout::text_width(&mixed) <= w {
        return Line::from(mixed);
    }
    Line::from(vec![Span::styled(
        format!(" {} ", active.title()),
        th.accent().add_modifier(Modifier::BOLD),
    )])
}

pub fn draw(f: &mut Frame<'_>, m: &Model, th: &Theme, ui: &mut Ui, area: Rect, borders: Borders) {
    let focused = m.focus == Focus::Pane;
    let title_w = if borders == Borders::ALL {
        area.width.saturating_sub(2)
    } else {
        area.width
    };
    let vibrating = m.tab == Tab::Screen
        && ui
            .screen
            .as_ref()
            .is_some_and(|s| s.vibrating && m.selected_device().is_some_and(|d| d.id == s.device));
    let mut block = Block::new()
        .borders(borders)
        .border_type(BorderType::Rounded)
        .border_style(if focused { th.accent() } else { th.dim() })
        .title(tab_title(th, m.tab, title_w as usize));
    if vibrating {
        block =
            block.title_top(Line::from(Span::styled(" ≋ vibrating ", th.accent())).right_aligned());
    }
    let inner = block.inner(area);
    f.render_widget(block, area);

    let Some(device) = m.selected_device() else {
        f.render_widget(
            centered(vec![Line::styled("No device selected", th.dim())], inner),
            inner,
        );
        return;
    };
    match m.tab {
        Tab::Screen => {
            let covered = m.ask.is_some() || m.scan.is_some();
            draw_screen(f, th, ui, device, inner, focused, covered)
        }
        Tab::Shell => draw_shell(f, th, ui, device, inner),
        Tab::Logcat => draw_logcat(f, th, ui, device, inner),
        Tab::Info => draw_info(f, m, th, device, inner),
    }
}

fn hint_lines<'a>(th: &Theme, title: String, hint: &'a str, inner: Rect) -> Paragraph<'a> {
    centered(
        vec![Line::styled(title, th.bold()), Line::styled(hint, th.dim())],
        inner,
    )
}

fn draw_screen(
    f: &mut Frame<'_>,
    th: &Theme,
    ui: &mut Ui,
    d: &DeviceView,
    inner: Rect,
    focused: bool,
    covered: bool,
) {
    let font = ui.font_size();
    let Some(screen) = ui.screen.as_mut().filter(|s| s.device == d.id) else {
        if !d.online
            && let Some(shot) = ui.lastshots.get_mut(&d.id)
            && shot.proto.is_some()
        {
            draw_lastshot(f, th, shot, font, inner);
            return;
        }
        f.render_widget(
            hint_lines(th, d.label.clone(), "Press ⏎ to show the screen", inner),
            inner,
        );
        return;
    };
    if let Some(viewer) = screen.viewer.as_mut() {
        let opts = PaneOptions {
            captured: focused,
            obscured: covered,
            detach_key: "Ctrl-]",
            ..PaneOptions::default()
        };
        viewer.draw(f, inner, &opts);
        return;
    }
    // The screencap fallback: a line says why, the rest is the picture.
    let mut inner = inner;
    if let Some(reason) = &screen.fallback {
        let [note, rest] =
            Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(inner);
        let text = format!(" {reason} · screencap instead, ⏎ tries the video again");
        let text = layout::clip(&text, note.width as usize);
        f.render_widget(Paragraph::new(Line::styled(text, th.dim())), note);
        inner = rest;
    }
    match screen.proto.as_mut() {
        Some(proto) => {
            let fit = fit_rect(inner, screen.size, font);
            screen.fit = fit;
            f.render_stateful_widget(
                StatefulImage::default().resize(Resize::Fit(None)),
                fit,
                proto,
            );
        }
        None => {
            screen.fit = Rect::default();
            f.render_widget(
                hint_lines(th, format!("{} {}", d.label, "·"), &screen.status, inner),
                inner,
            );
        }
    }
}

/// An offline device's stored last picture, grayed, under a line that says
/// when it was taken.
fn draw_lastshot(
    f: &mut Frame<'_>,
    th: &Theme,
    shot: &mut LastShotView,
    font: (u16, u16),
    inner: Rect,
) {
    let [note, rest] = Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(inner);
    let text = format!(
        " {}",
        crate::lastshot::caption(true, crate::lastshot::now_secs(), shot.at)
    );
    let text = layout::clip(&text, note.width as usize);
    f.render_widget(Paragraph::new(Line::styled(text, th.dim())), note);
    if let Some(proto) = shot.proto.as_mut() {
        let fit = fit_rect(rest, shot.size, font);
        f.render_stateful_widget(
            StatefulImage::default().resize(Resize::Fit(None)),
            fit,
            proto,
        );
    }
}

fn draw_shell(f: &mut Frame<'_>, th: &Theme, ui: &mut Ui, d: &DeviceView, inner: Rect) {
    let Some(shell) = ui.shells.get_mut(&d.id) else {
        f.render_widget(
            hint_lines(th, d.label.clone(), "Press s to open a shell", inner),
            inner,
        );
        return;
    };
    shell.resize(inner.height, inner.width);
    if let Ok(mut parser) = shell.parser.lock() {
        parser.screen_mut().set_scrollback(shell.scroll);
        f.render_widget(PseudoTerminal::new(parser.screen()), inner);
        parser.screen_mut().set_scrollback(0);
    }
    if shell.exited.load(std::sync::atomic::Ordering::Relaxed) {
        let note = Paragraph::new(Line::styled(" shell ended: s opens a new one ", th.dim()))
            .alignment(Alignment::Right);
        let [_, bottom] =
            Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(inner);
        f.render_widget(note, bottom);
    }
}

fn draw_logcat(f: &mut Frame<'_>, th: &Theme, ui: &mut Ui, d: &DeviceView, inner: Rect) {
    let Some(view) = ui.logs.get_mut(&d.id) else {
        f.render_widget(
            hint_lines(th, d.label.clone(), "Press l to show the log", inner),
            inner,
        );
        return;
    };
    super::logcat::draw(f, th, view, inner);
}

fn draw_info(f: &mut Frame<'_>, m: &Model, th: &Theme, d: &DeviceView, inner: Rect) {
    let local = m
        .devices
        .iter()
        .position(|x| x.id == d.id)
        .and_then(|i| m.serials.get(i))
        .and_then(|s| s.as_deref());
    let mut rows: Vec<(&str, String)> = vec![
        ("id", d.id.clone()),
        ("label", d.label.clone()),
        ("state", d.state.clone()),
        ("model", d.model.clone().unwrap_or_default()),
        ("product", d.product.clone().unwrap_or_default()),
        ("codename", d.device.clone().unwrap_or_default()),
        ("kind", d.form_factor.clone()),
        (
            "root",
            match d.rooted {
                Some(true) => "yes".to_owned(),
                Some(false) => "no".to_owned(),
                None => String::new(),
            },
        ),
        ("serial", d.serial.clone().unwrap_or_default()),
        ("transport", d.transport.clone().unwrap_or_default()),
    ];
    if let Some(l) = local {
        rows.push(("local serial", l.to_owned()));
    }
    if let Some(p) = d.proxy_port {
        rows.push(("proxy port", p.to_string()));
    }
    if let Some(node) = &d.server {
        rows.push(("via", node.clone()));
    }
    if d.confirm.connect {
        rows.push(("confirm", format!("{} connect", th.st.icon(Glyph::Lock))));
    }
    let rows: Vec<(&str, String)> = rows
        .into_iter()
        .filter(|(_, v)| !v.trim().is_empty())
        .collect();
    let w = inner.width as usize;
    let mut lines: Vec<Line> = Vec::new();
    if w >= 40 {
        // Label column, long values wrap under themselves.
        let lw = 14;
        for (k, v) in rows {
            for (i, text) in layout::wrap_chars(&v, w - lw, w - lw)
                .into_iter()
                .enumerate()
            {
                let label = if i == 0 {
                    format!("{k:<lw$}")
                } else {
                    " ".repeat(lw)
                };
                lines.push(Line::from(vec![
                    Span::styled(label, th.dim()),
                    Span::raw(text.to_owned()),
                ]));
            }
        }
    } else {
        // Narrow: the label above its value.
        for (k, v) in rows {
            lines.push(Line::styled(k.to_owned(), th.dim()));
            for text in layout::wrap_chars(&v, w.saturating_sub(1), w.saturating_sub(1)) {
                lines.push(Line::raw(format!(" {text}")));
            }
        }
    }
    f.render_widget(Paragraph::new(lines), inner);
}
