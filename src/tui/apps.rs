//! The TUI's app view (`A`): a device's apps with their version and state,
//! the same actions as the web Apps tab (start, force stop, uninstall, remove
//! for the user, disable, enable, clear data or cache, app info) and the
//! install of APKs and split bundles from a path. The view is pure state;
//! `mod.rs` runs the requests it asks for.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicU64;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Color, Modifier};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::layout;
use super::view::{Level, Notice, Theme, centered, spinner};
use crate::apk::api::{InstallResultInfo, PackageInfo, UploadInfo};
use crate::apps::RemoteApp;
use crate::apps::admin::AppAction;
use crate::apps::install::InstallOpts;
use crate::apps::inventory::AppFacts;
use crate::apps::list::{AppRow, Kind, Sort, merge};

/// What a key asks the event loop to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Act {
    None,
    Close,
    /// Fetch the app list again (`refresh`: the hub rebuilds its catalog).
    Reload {
        refresh: bool,
    },
    Run(AppAction, String),
    /// Upload these files to be read and installed.
    Stage(Vec<PathBuf>),
    Install(Vec<String>, InstallOpts),
    /// Drop uploads that will not be installed.
    Discard(Vec<String>),
    /// An install is over: drop its uploads and load the list again.
    Finish(Vec<String>),
    /// Stop uploading.
    Cancel,
    Say(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Confirm {
    pub action: AppAction,
    pub package: String,
    pub label: String,
}

/// The path being typed at the install prompt.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PathPrompt {
    pub text: String,
    /// What Tab found: the matching entries.
    pub options: Vec<String>,
    pub error: Option<String>,
}

/// Files going up to the hub, one after the other.
#[derive(Debug, Clone)]
pub struct Uploading {
    pub files: Vec<PathBuf>,
    pub index: usize,
    /// Bytes of the current file handed to the connection.
    pub sent: Arc<AtomicU64>,
    pub size: u64,
}

/// What the hub read from the uploads, waiting for a yes.
#[derive(Debug, Clone)]
pub struct Review {
    pub uploads: Vec<UploadInfo>,
    pub opts: InstallOpts,
}

impl Review {
    pub fn tokens(&self) -> Vec<String> {
        self.uploads.iter().map(|u| u.token.clone()).collect()
    }

    pub fn packages(&self) -> impl Iterator<Item = &PackageInfo> {
        self.uploads.iter().flat_map(|u| &u.packages)
    }

    /// Whether anything can be installed (some app is not blocked).
    pub fn installable(&self) -> bool {
        self.packages().any(|p| !p.blocked())
    }
}

#[derive(Debug, Clone, Default)]
pub enum Mode {
    #[default]
    List,
    Filter,
    Confirm(Confirm),
    Path(PathPrompt),
    Uploading(Uploading),
    Review(Review),
    Installing,
    Done(Done),
}

/// How an install ended. The uploads stay on the hub until the view leaves
/// this mode, so a refused downgrade can be retried without uploading again.
#[derive(Debug, Clone)]
pub struct Done {
    pub results: Vec<InstallResultInfo>,
    pub review: Review,
}

impl Done {
    /// The hub refused a downgrade that was not allowed.
    pub fn can_retry_downgrade(&self) -> bool {
        !self.review.opts.downgrade
            && self
                .results
                .iter()
                .any(|r| !r.ok && r.retry.as_deref() == Some("downgrade"))
    }
}

#[derive(Debug, Default)]
pub struct AppsView {
    pub device: String,
    pub label: String,
    pub catalog: Vec<RemoteApp>,
    pub facts: Vec<AppFacts>,
    /// The versions and states did not load (the list still shows).
    pub facts_error: Option<String>,
    /// Every installed package, not only launchable and disabled apps.
    pub every: bool,
    pub kind: Kind,
    pub sort: Sort,
    pub filter: String,
    pub rows: Vec<AppRow>,
    /// Position in [`AppsView::visible`].
    pub selected: usize,
    pub loaded: bool,
    pub error: Option<String>,
    pub tick: usize,
    pub mode: Mode,
    /// The review an install in progress was started from.
    pub pending: Option<Review>,
    /// The hub's refresh count of this device's list when last asked (the
    /// hub keeps the list current; a new count means: fetch it again).
    pub generation: Option<u64>,
    /// When the hub was asked last, and whether an answer is awaited.
    pub generation_asked: Option<std::time::Instant>,
    pub generation_pending: bool,
    /// Packages uninstalled and dropped locally, until a reload confirms them.
    pub removed: Vec<String>,
}

/// How often the hub is asked whether the list changed.
pub const GENERATION_EVERY: std::time::Duration = std::time::Duration::from_secs(3);

impl AppsView {
    pub fn new(device: &str, label: &str) -> Self {
        Self {
            device: device.to_owned(),
            label: label.to_owned(),
            ..Self::default()
        }
    }

    /// Whether it is time to ask the hub for the list's generation (not while
    /// an answer or the list itself is awaited).
    pub fn generation_due(&self, now: std::time::Instant) -> bool {
        self.loaded
            && !self.generation_pending
            && self
                .generation_asked
                .is_none_or(|t| now.duration_since(t) >= GENERATION_EVERY)
    }

    /// The hub's generation arrived; true when the list changed since the
    /// last one seen (the first answer only sets the baseline).
    pub fn generation_seen(&mut self, generation: u64) -> bool {
        self.generation_pending = false;
        let changed = self.generation.is_some_and(|g| g != generation);
        self.generation = Some(generation);
        changed
    }

    pub fn set(&mut self, catalog: Vec<RemoteApp>, facts: Result<Vec<AppFacts>, String>) {
        let keep = self.current().map(|r| r.package.clone());
        self.catalog = catalog;
        match facts {
            Ok(f) => {
                self.facts = f;
                self.facts_error = None;
            }
            Err(e) => self.facts_error = Some(e),
        }
        self.loaded = true;
        self.error = None;
        self.rebuild();
        if let Some(i) = keep.and_then(|k| self.visible().iter().position(|r| r.package == k)) {
            self.selected = i;
        }
        self.clamp();
    }

    /// Show the effect of a successful action at once; the reload that
    /// follows reconciles it.
    pub fn apply(&mut self, action: AppAction, package: &str) {
        match action {
            AppAction::Uninstall | AppAction::UninstallUser => {
                self.catalog.retain(|a| a.package != package);
                self.facts.retain(|f| f.package != package);
                if action == AppAction::Uninstall {
                    self.removed.push(package.to_owned());
                }
            }
            AppAction::Disable | AppAction::Enable => {
                for f in self.facts.iter_mut().filter(|f| f.package == package) {
                    f.enabled = action == AppAction::Enable;
                }
            }
            _ => return,
        }
        self.rebuild();
        self.clamp();
    }

    /// After a reload: a message when an uninstalled app is still listed
    /// (the uninstall did not hold), else none. Clears the pending checks.
    pub fn still_installed(&mut self) -> Option<String> {
        let back: Vec<String> = std::mem::take(&mut self.removed)
            .into_iter()
            .filter(|p| self.rows.iter().any(|r| &r.package == p))
            .collect();
        (!back.is_empty()).then(|| format!("still installed: {}", back.join(", ")))
    }

    /// Joins the catalog and the inventory again (after a toggle).
    pub fn rebuild(&mut self) {
        self.rows = merge(&self.catalog, &self.facts, self.every);
        self.sort.apply(&mut self.rows);
    }

    /// The rows that pass the kind and the filter, in order.
    pub fn visible(&self) -> Vec<&AppRow> {
        self.rows
            .iter()
            .filter(|r| self.kind.allows(r) && r.matches(&self.filter))
            .collect()
    }

    pub fn current(&self) -> Option<&AppRow> {
        self.visible().get(self.selected).copied()
    }

    pub fn clamp(&mut self) {
        self.selected = self.selected.min(self.visible().len().saturating_sub(1));
    }

    fn action_on_current(&self, action: AppAction) -> Act {
        let Some(r) = self.current() else {
            return Act::Say("no app selected".into());
        };
        match action {
            AppAction::Uninstall if !r.uninstallable => Act::Say(format!(
                "{} is a system app: U removes it for the user (reversible), d disables it",
                r.label
            )),
            AppAction::Enable if r.enabled => Act::Say(format!("{} is already enabled", r.label)),
            AppAction::Disable if !r.enabled => {
                Act::Say(format!("{} is already disabled", r.label))
            }
            AppAction::Launch if !r.launchable => {
                Act::Say(format!("{} has no launcher entry", r.label))
            }
            _ if action.confirm_question().is_some() => Act::None,
            _ => Act::Run(action, r.package.clone()),
        }
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> Act {
        match std::mem::take(&mut self.mode) {
            Mode::List => self.list_key(key),
            Mode::Filter => {
                self.filter_key(key);
                Act::None
            }
            Mode::Confirm(c) => self.confirm_key(key, c),
            Mode::Path(p) => self.path_key(key, p),
            Mode::Uploading(u) => {
                if matches!(key.code, KeyCode::Esc) {
                    return Act::Cancel;
                }
                self.mode = Mode::Uploading(u);
                Act::None
            }
            Mode::Review(r) => self.review_key(key, r),
            Mode::Installing => {
                self.mode = Mode::Installing;
                Act::None
            }
            Mode::Done(mut d) => {
                if key.code == KeyCode::Char('d') && d.can_retry_downgrade() {
                    d.review.opts.downgrade = true;
                    self.mode = Mode::Review(d.review);
                    return Act::None;
                }
                Act::Finish(d.review.tokens())
            }
        }
    }

    fn list_key(&mut self, key: KeyEvent) -> Act {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let len = self.visible().len();
        match key.code {
            KeyCode::Esc if !self.filter.is_empty() => {
                self.filter.clear();
                self.selected = 0;
                return Act::None;
            }
            KeyCode::Esc | KeyCode::Char('q') => return Act::Close,
            KeyCode::Char('r') => return Act::Reload { refresh: true },
            KeyCode::Down | KeyCode::Char('j') if len > 0 => {
                self.selected = (self.selected + 1) % len
            }
            KeyCode::Up | KeyCode::Char('k') if len > 0 => {
                self.selected = (self.selected + len - 1) % len
            }
            KeyCode::PageDown => self.selected = (self.selected + 10).min(len.saturating_sub(1)),
            KeyCode::PageUp => self.selected = self.selected.saturating_sub(10),
            KeyCode::Char('g') | KeyCode::Home => self.selected = 0,
            KeyCode::Char('G') | KeyCode::End => self.selected = len.saturating_sub(1),
            KeyCode::Char('/') => {
                self.mode = Mode::Filter;
                return Act::None;
            }
            KeyCode::Char('s') => {
                let keep = self.current().map(|r| r.package.clone());
                self.sort = self.sort.next();
                self.sort.apply(&mut self.rows);
                self.restore(keep);
                return Act::Say(format!("sorted by {}", self.sort.name()));
            }
            KeyCode::Char('t') => {
                self.kind = self.kind.next();
                self.selected = 0;
                return Act::Say(format!("showing {}", self.kind.name()));
            }
            KeyCode::Char('a') => {
                self.every = !self.every;
                let keep = self.current().map(|r| r.package.clone());
                self.rebuild();
                self.restore(keep);
                return Act::Say(if self.every {
                    "showing every installed package".into()
                } else {
                    "showing launchable and disabled apps".into()
                });
            }
            KeyCode::Char('I') | KeyCode::Char('+') if !ctrl => {
                self.mode = Mode::Path(PathPrompt::default());
                return Act::None;
            }
            _ => {}
        }
        if ctrl {
            return Act::None;
        }
        let action = match key.code {
            KeyCode::Enter | KeyCode::Char('o') => AppAction::Launch,
            KeyCode::Char('f') => AppAction::ForceStop,
            KeyCode::Char('u') => AppAction::Uninstall,
            KeyCode::Char('U') => AppAction::UninstallUser,
            KeyCode::Char('d') => AppAction::Disable,
            KeyCode::Char('e') => AppAction::Enable,
            KeyCode::Char('c') => AppAction::ClearData,
            KeyCode::Char('C') => AppAction::ClearCache,
            KeyCode::Char('i') => AppAction::AppInfo,
            _ => return Act::None,
        };
        let act = self.action_on_current(action);
        if act == Act::None
            && let Some(r) = self.current()
        {
            // A destructive action asks first.
            self.mode = Mode::Confirm(Confirm {
                action,
                package: r.package.clone(),
                label: r.label.clone(),
            });
        }
        act
    }

    fn restore(&mut self, package: Option<String>) {
        if let Some(i) = package.and_then(|k| self.visible().iter().position(|r| r.package == k)) {
            self.selected = i;
        }
        self.clamp();
    }

    fn filter_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                self.filter.clear();
                self.mode = Mode::List;
            }
            KeyCode::Enter => self.mode = Mode::List,
            KeyCode::Backspace => {
                self.filter.pop();
                self.mode = Mode::Filter;
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.filter.push(c);
                self.mode = Mode::Filter;
            }
            _ => self.mode = Mode::Filter,
        }
        self.selected = 0;
    }

    fn confirm_key(&mut self, key: KeyEvent, c: Confirm) -> Act {
        match key.code {
            KeyCode::Char('y' | 'Y') | KeyCode::Enter => Act::Run(c.action, c.package),
            KeyCode::Char('n' | 'N') | KeyCode::Esc => Act::Say("cancelled".into()),
            _ => {
                self.mode = Mode::Confirm(c);
                Act::None
            }
        }
    }

    fn path_key(&mut self, key: KeyEvent, mut p: PathPrompt) -> Act {
        p.error = None;
        match key.code {
            KeyCode::Esc => return Act::None,
            KeyCode::Enter => match expand_paths(&p.text) {
                Ok(files) => return Act::Stage(files),
                Err(e) => p.error = Some(e),
            },
            KeyCode::Tab => {
                let c = complete_path(&p.text);
                p.text = c.value;
                p.options = c.options;
            }
            KeyCode::Backspace => {
                p.text.pop();
                p.options.clear();
            }
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                p.text.clear();
                p.options.clear();
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                p.text.push(c);
                p.options.clear();
            }
            _ => {}
        }
        self.mode = Mode::Path(p);
        Act::None
    }

    fn review_key(&mut self, key: KeyEvent, mut r: Review) -> Act {
        match key.code {
            KeyCode::Char('y' | 'Y') | KeyCode::Enter if r.installable() => {
                let (tokens, opts) = (r.tokens(), r.opts);
                self.mode = Mode::Installing;
                return Act::Install(tokens, opts);
            }
            KeyCode::Esc | KeyCode::Char('n' | 'N' | 'q') => return Act::Discard(r.tokens()),
            KeyCode::Char('d') => r.opts.downgrade = !r.opts.downgrade,
            KeyCode::Char('g') => r.opts.grant = !r.opts.grant,
            KeyCode::Char('R') => r.opts.replace = !r.opts.replace,
            _ => {}
        }
        self.mode = Mode::Review(r);
        Act::None
    }
}

const EXTENSIONS: [&str; 4] = [".apk", ".apks", ".xapk", ".apkm"];

fn is_installable_name(name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    EXTENSIONS.iter().any(|e| l.ends_with(e))
}

fn expand_home(text: &str) -> PathBuf {
    match text.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => {
            let home = std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_default();
            home.join(rest.trim_start_matches('/'))
        }
        _ => PathBuf::from(text),
    }
}

/// The files a typed path stands for: the file itself, or the APKs and
/// bundles in a directory (a base and its splits, say).
pub fn expand_paths(text: &str) -> Result<Vec<PathBuf>, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("type the path of an APK or a bundle".into());
    }
    let path = expand_home(text);
    let meta = std::fs::metadata(&path).map_err(|e| format!("{text}: {e}"))?;
    if meta.is_file() {
        return if is_installable_name(&path.to_string_lossy()) {
            Ok(vec![path])
        } else {
            Err(format!(
                "{text} is not an APK or a bundle (.apk, .apks, .xapk, .apkm)"
            ))
        };
    }
    let mut files: Vec<PathBuf> = std::fs::read_dir(&path)
        .map_err(|e| format!("{text}: {e}"))?
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| e.path())
        .filter(|p| is_installable_name(&p.to_string_lossy()))
        .collect();
    files.sort();
    if files.is_empty() {
        Err(format!("{text} holds no .apk, .apks, .xapk or .apkm files"))
    } else {
        Ok(files)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Completion {
    pub value: String,
    pub options: Vec<String>,
}

/// Tab completion of a path: directories and installable files.
pub fn complete_path(input: &str) -> Completion {
    let (dir_text, prefix) = match input.rfind('/') {
        Some(i) => (&input[..=i], &input[i + 1..]),
        None => ("", input),
    };
    let dir = if dir_text.is_empty() {
        PathBuf::from(".")
    } else {
        expand_home(dir_text)
    };
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let is_dir = e.path().is_dir();
            let keep = name.starts_with(prefix)
                && (prefix.starts_with('.') || !name.starts_with('.'))
                && (is_dir || is_installable_name(&name));
            keep.then(|| if is_dir { format!("{name}/") } else { name })
        })
        .collect();
    names.sort();
    let common = names
        .iter()
        .map(String::as_str)
        .reduce(|a, b| {
            let n = a.chars().zip(b.chars()).take_while(|(x, y)| x == y).count();
            &a[..a.char_indices().nth(n).map_or(a.len(), |(i, _)| i)]
        })
        .unwrap_or(prefix);
    Completion {
        value: format!("{dir_text}{common}"),
        options: if names.len() > 1 { names } else { Vec::new() },
    }
}

// ---- drawing ------------------------------------------------------------------

fn row_line<'a>(r: &AppRow, selected: bool, w: usize, th: &Theme) -> Line<'a> {
    let name = if r.enabled { th.bold() } else { th.dim() };
    let mut spans = vec![
        Span::raw(if selected { "▌ " } else { "  " }),
        Span::styled(r.label.clone(), name),
        Span::styled(format!("  {}", r.package), th.dim()),
    ];
    let v = r.version();
    if !v.is_empty() {
        spans.push(Span::raw(format!("  {v}")));
    }
    let mut flags = Vec::new();
    if r.system {
        flags.push("system");
    }
    if !r.enabled {
        flags.push("disabled");
    }
    if !r.launchable {
        flags.push("no launcher");
    }
    if !flags.is_empty() {
        spans.push(Span::styled(format!("  [{}]", flags.join(", ")), th.dim()));
    }
    let line = Line::from(layout::clip_spans(spans, w));
    if selected {
        line.style(th.selected())
    } else {
        line
    }
}

fn message<'a>(th: &Theme, level: Level, text: &str) -> Line<'a> {
    let style = match level {
        Level::Info => th.accent(),
        Level::Ok => th.color(Color::Green),
        Level::Err => th.color(Color::Red),
    };
    Line::styled(text.to_owned(), style)
}

fn package_lines<'a>(p: &PackageInfo, th: &Theme) -> Vec<Line<'a>> {
    let mut out = vec![Line::styled(p.title(), th.bold())];
    let mut row = |k: &str, v: String| {
        out.push(Line::from(vec![
            Span::styled(format!("  {k:<9}"), th.dim()),
            Span::raw(v),
        ]));
    };
    row("version", p.version_text());
    if let Some(r) = p.relation_text() {
        row("device", r);
    }
    row("contains", p.contents_text());
    if let Some(m) = p.min_sdk {
        row("min API", m.to_string());
    }
    if !p.abis.is_empty() {
        row("native", p.abis.join(", "));
    }
    if let Some(d) = &p.device {
        for s in &d.plan.skipped {
            row("skipped", format!("{}: {}", s.name, s.reason));
        }
    }
    for n in &p.notes {
        row("note", n.clone());
    }
    if let Some(d) = &p.device {
        for m in &d.problems {
            out.push(Line::styled(format!("  {m}"), th.color(Color::Red)));
        }
        for m in &d.warnings {
            out.push(Line::styled(format!("  {m}"), th.color(Color::Yellow)));
        }
    }
    out.push(Line::raw(""));
    out
}

fn check<'a>(on: bool, key: &'a str, what: &'a str, th: &Theme) -> Vec<Span<'a>> {
    vec![
        Span::styled(
            format!("[{}] ", if on { "x" } else { " " }),
            if on { th.accent() } else { th.dim() },
        ),
        Span::styled(format!("{key} "), th.accent()),
        Span::raw(what),
    ]
}

/// Draw the app view over the whole screen.
pub fn draw(f: &mut Frame<'_>, v: &AppsView, notice: Option<&Notice>, th: &Theme) {
    let (chrome, inner, foot_h) = layout::frame(f.area(), true);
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
            format!("Apps · {}", v.label),
            th.accent().add_modifier(Modifier::BOLD),
        )),
        head,
    );
    let visible = v.visible();
    let mut st = vec![
        Span::styled(v.kind.name(), th.accent()),
        Span::styled(
            format!(" · {} of {}", visible.len(), v.rows.len()),
            th.dim(),
        ),
        Span::styled(format!(" · sort: {}", v.sort.name()), th.dim()),
    ];
    if !v.filter.is_empty() || matches!(v.mode, Mode::Filter) {
        st.push(Span::styled(
            format!(
                " · /{}{}",
                v.filter,
                if matches!(v.mode, Mode::Filter) {
                    "▏"
                } else {
                    ""
                }
            ),
            th.accent(),
        ));
    }
    if v.every {
        st.push(Span::styled(" · every package", th.dim()));
    }
    f.render_widget(
        Paragraph::new(Line::from(layout::clip_spans(st, w))),
        status,
    );

    match &v.mode {
        Mode::Path(p) => {
            let mut lines = vec![
                Line::styled("Install from a path", th.bold()),
                Line::styled(
                    "an .apk, .apks, .xapk or .apkm file, or a folder of them (a base and its splits)",
                    th.dim(),
                ),
                Line::raw(""),
                Line::from(vec![
                    Span::styled("> ", th.accent()),
                    Span::raw(p.text.clone()),
                    Span::styled("▏", th.accent()),
                ]),
            ];
            if let Some(e) = &p.error {
                lines.push(Line::styled(e.clone(), th.color(Color::Red)));
            }
            for o in p
                .options
                .iter()
                .take(body.height.saturating_sub(6) as usize)
            {
                lines.push(Line::styled(format!("  {o}"), th.dim()));
            }
            f.render_widget(Paragraph::new(lines), body);
        }
        Mode::Uploading(u) => {
            let done = u.sent.load(std::sync::atomic::Ordering::Relaxed);
            let pct = (done * 100).checked_div(u.size).unwrap_or(0);
            let name = u
                .files
                .get(u.index)
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            let lines = vec![
                Line::styled(
                    format!(
                        "{} uploading {}/{}",
                        spinner(th, v.tick),
                        u.index + 1,
                        u.files.len()
                    ),
                    th.bold(),
                ),
                Line::styled(format!("{name}  {pct}%"), th.dim()),
            ];
            f.render_widget(centered(lines, body), body);
        }
        Mode::Review(r) => {
            let mut lines: Vec<Line> = vec![Line::styled(
                format!("Install on {}?", v.label),
                th.accent().add_modifier(Modifier::BOLD),
            )];
            lines.push(Line::raw(""));
            for p in r.packages() {
                lines.extend(package_lines(p, th));
            }
            lines.push(Line::from(check(
                r.opts.downgrade,
                "d",
                "allow a downgrade",
                th,
            )));
            lines.push(Line::from(check(
                r.opts.grant,
                "g",
                "grant all permissions",
                th,
            )));
            lines.push(Line::from(check(
                r.opts.replace,
                "R",
                "replace an installed version",
                th,
            )));
            f.render_widget(Paragraph::new(lines), body);
        }
        Mode::Installing => {
            f.render_widget(
                centered(
                    vec![Line::styled(
                        format!("{} installing on {}", spinner(th, v.tick), v.label),
                        th.bold(),
                    )],
                    body,
                ),
                body,
            );
        }
        Mode::Done(done) => {
            let mut lines = vec![Line::styled("Install finished", th.bold()), Line::raw("")];
            for r in &done.results {
                let name = r.label.clone().unwrap_or_else(|| r.package.clone());
                if r.ok {
                    lines.push(Line::styled(
                        format!("✓ {name}: {}", r.message),
                        th.color(Color::Green),
                    ));
                    for w in &r.warnings {
                        lines.push(Line::styled(format!("  {w}"), th.color(Color::Yellow)));
                    }
                } else {
                    let hint =
                        if done.can_retry_downgrade() && r.retry.as_deref() == Some("downgrade") {
                            "  (d: retry and allow the downgrade)"
                        } else {
                            ""
                        };
                    lines.push(Line::styled(
                        format!("✗ {name}: {}{hint}", r.message),
                        th.color(Color::Red),
                    ));
                    if let Some(c) = &r.code {
                        lines.push(Line::styled(format!("  {c}"), th.dim()));
                    }
                }
            }
            f.render_widget(Paragraph::new(lines), body);
        }
        _ => {
            if let Some(err) = &v.error {
                let lines = vec![
                    Line::styled(
                        "Cannot load the apps",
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
            } else if visible.is_empty() {
                f.render_widget(
                    centered(
                        vec![
                            Line::styled("No apps match", th.bold()),
                            Line::styled(
                                "t changes the kind, a shows every package, esc clears the filter.",
                                th.dim(),
                            ),
                        ],
                        body,
                    ),
                    body,
                );
            } else {
                let rows = body.height as usize;
                let start = v.selected.saturating_sub(rows.saturating_sub(1));
                let lines: Vec<Line> = visible
                    .iter()
                    .enumerate()
                    .skip(start)
                    .take(rows)
                    .map(|(i, r)| row_line(r, i == v.selected, w, th))
                    .collect();
                f.render_widget(Paragraph::new(lines), body);
            }
        }
    }

    // Footer: a question or a notice, then the keys.
    let (note, keys) = if foot.height >= 2 {
        let [n, k] = Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).areas(foot);
        (Some(n), k)
    } else {
        (None, foot)
    };
    if let Some(note) = note {
        if let Mode::Confirm(c) = &v.mode {
            let q = c.action.confirm_question().unwrap_or("Continue with");
            f.render_widget(
                Paragraph::new(Line::styled(
                    format!("{q} {} ({})?  y yes · n no", c.label, c.package),
                    th.color(Color::Yellow),
                )),
                note,
            );
        } else if let Some(e) = v.facts_error.as_deref().filter(|_| notice.is_none()) {
            f.render_widget(
                Paragraph::new(Line::styled(format!("versions unavailable: {e}"), th.dim())),
                note,
            );
        } else if let Some(n) = notice {
            f.render_widget(Paragraph::new(message(th, n.level, &n.text)), note);
        }
    }
    let width = keys.width as usize;
    let line = match &v.mode {
        Mode::Path(_) => layout::hints_fit(
            th,
            &[
                ("⏎", "install", 0),
                ("tab", "complete", 1),
                ("^u", "clear", 2),
                ("esc", "cancel", 0),
            ],
            width,
        ),
        Mode::Review(r) => {
            let yes = if r.installable() {
                "install"
            } else {
                "(nothing fits)"
            };
            layout::hints_fit(
                th,
                &[("y", yes, 0), ("d g R", "options", 2), ("n", "cancel", 0)],
                width,
            )
        }
        Mode::Confirm(_) => layout::hints_fit(th, &[("y", "yes", 0), ("n", "no", 0)], width),
        Mode::Filter => layout::hints_fit(th, &[("⏎", "keep", 0), ("esc", "clear", 0)], width),
        Mode::Uploading(_) => layout::hints_fit(th, &[("esc", "cancel", 0)], width),
        Mode::Installing => layout::hints_fit(th, &[], width),
        Mode::Done(d) => {
            if d.can_retry_downgrade() {
                layout::hints_fit(
                    th,
                    &[
                        ("d", "retry as a downgrade", 0),
                        ("any other key", "back to the list", 0),
                    ],
                    width,
                )
            } else {
                layout::hints_fit(th, &[("any key", "back to the list", 0)], width)
            }
        }
        Mode::List => layout::hints_fit(
            th,
            &[
                ("↑↓", "navigate", 2),
                ("⏎", "start", 1),
                ("f", "stop", 3),
                ("u", "uninstall", 2),
                ("U", "remove for user", 6),
                ("d e", "disable/enable", 3),
                ("c C", "clear data/cache", 4),
                ("i", "app info", 5),
                ("I", "install", 1),
                ("/", "filter", 2),
                ("s t a", "sort/kind/all", 4),
                ("r", "reload", 6),
                ("esc", "back", 0),
            ],
            width,
        ),
    };
    f.render_widget(Paragraph::new(line), keys);
}

/// A file name for display.
pub fn short(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apk::api::{DeviceInfo, PlanInfo};
    use crate::apk::bundle::Kind as PkgKind;
    use crate::apps::installed::Relation;

    fn key(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
    }

    fn enter() -> KeyEvent {
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
    }

    fn app(label: &str, package: &str, system: bool) -> RemoteApp {
        RemoteApp {
            package: package.into(),
            activity: None,
            label: label.into(),
            has_icon: false,
            secure: false,
            system,
            uninstallable: !system,
        }
    }

    fn fact(package: &str, enabled: bool, system: bool) -> AppFacts {
        AppFacts {
            package: package.into(),
            version_name: Some("2.0".into()),
            version_code: Some(2),
            enabled,
            system,
        }
    }

    fn view() -> AppsView {
        let mut v = AppsView::new("p11", "Pixel");
        v.set(
            vec![
                app("Zed", "org.zed.app", false),
                app("Alpha", "org.alpha.app", false),
                app("Settings", "com.android.settings", true),
            ],
            Ok(vec![
                fact("org.zed.app", true, false),
                fact("org.alpha.app", true, false),
                fact("com.android.settings", true, true),
                fact("com.old.app", false, false),
                fact("com.lib.x", true, true),
            ]),
        );
        v
    }

    fn pkg(relation: Relation, problems: &[&str]) -> PackageInfo {
        PackageInfo {
            package: "com.x.app".into(),
            label: Some("X".into()),
            version_name: Some("1".into()),
            version_code: Some(1),
            min_sdk: None,
            target_sdk: None,
            abis: vec![],
            permissions: vec![],
            kind: PkgKind::Apk,
            icon: None,
            parts: vec![],
            obbs: vec![],
            notes: vec![],
            device: Some(DeviceInfo {
                id: "p11".into(),
                sdk: None,
                abis: vec![],
                installed: None,
                relation,
                warnings: vec![],
                problems: problems.iter().map(|s| (*s).to_owned()).collect(),
                plan: PlanInfo::default(),
            }),
        }
    }

    #[test]
    fn lists_launchable_and_disabled_apps_sorted() {
        let v = view();
        let names: Vec<&str> = v.visible().iter().map(|r| r.label.as_str()).collect();
        assert_eq!(names.len(), 4, "{names:?}");
        assert_eq!(names[0], "Alpha");
        assert!(names.contains(&"Settings") && names.contains(&"Zed"));
        assert!(
            v.visible()
                .iter()
                .any(|r| r.package == "com.old.app" && !r.enabled)
        );
    }

    #[test]
    fn actions_apply_at_once_and_the_reload_reconciles() {
        let mut v = view();
        v.apply(AppAction::Uninstall, "org.alpha.app");
        assert_eq!(v.visible().len(), 3);
        assert!(v.visible().iter().all(|r| r.package != "org.alpha.app"));
        v.apply(AppAction::Disable, "org.zed.app");
        assert!(
            v.visible()
                .iter()
                .any(|r| r.package == "org.zed.app" && !r.enabled)
        );
        // A reload that still lists it: the uninstall did not hold.
        let (catalog, facts) = (v.catalog.clone(), v.facts.clone());
        v.set(catalog, Ok(facts));
        assert_eq!(v.still_installed(), None);
        let mut w = view();
        w.apply(AppAction::Uninstall, "org.alpha.app");
        w.removed = vec!["org.zed.app".into()];
        assert!(
            w.still_installed()
                .is_some_and(|t| t.contains("org.zed.app"))
        );
    }

    #[test]
    fn filter_kind_sort_and_every() {
        let mut v = view();
        assert_eq!(v.visible().len(), 4, "3 launchable + 1 disabled");
        v.handle_key(key('/'));
        for c in "zed".chars() {
            v.handle_key(key(c));
        }
        v.handle_key(enter());
        assert_eq!(v.visible().len(), 1);
        assert_eq!(v.current().unwrap().package, "org.zed.app");
        assert_eq!(
            v.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
            Act::None
        );
        assert_eq!(v.visible().len(), 4, "esc clears the filter first");
        v.handle_key(key('t'));
        assert!(v.visible().iter().all(|r| !r.system), "user apps");
        v.handle_key(key('t'));
        assert!(v.visible().iter().all(|r| r.system), "system apps");
        v.handle_key(key('t'));
        v.handle_key(key('a'));
        assert_eq!(v.visible().len(), 5, "every package");
        v.handle_key(key('s'));
        assert_eq!(v.sort, Sort::Package);
        assert_eq!(v.visible()[0].package, "com.android.settings");
        assert_eq!(v.handle_key(key('q')), Act::Close);
    }

    #[test]
    fn a_new_generation_means_the_list_changed() {
        let mut v = view();
        let t0 = std::time::Instant::now();
        assert!(v.generation_due(t0), "a loaded list is checked");
        v.generation_asked = Some(t0);
        v.generation_pending = true;
        assert!(
            !v.generation_due(t0 + GENERATION_EVERY),
            "an answer is awaited"
        );
        // The first answer is the baseline, not a change.
        assert!(!v.generation_seen(4));
        assert!(!v.generation_due(t0 + GENERATION_EVERY / 2), "not yet");
        assert!(v.generation_due(t0 + GENERATION_EVERY));
        assert!(!v.generation_seen(4), "same count: nothing to fetch");
        assert!(v.generation_seen(5), "an app came or went");
        assert!(!v.generation_seen(5));
        v.loaded = false;
        assert!(
            !v.generation_due(t0 + GENERATION_EVERY * 9),
            "not while loading"
        );
    }

    #[test]
    fn selection_survives_a_reload() {
        let mut v = view();
        v.handle_key(key('G'));
        let pkg = v.current().unwrap().package.clone();
        v.set(v.catalog.clone(), Ok(v.facts.clone()));
        assert_eq!(v.current().unwrap().package, pkg);
    }

    #[test]
    fn plain_actions_run_and_destructive_ones_ask() {
        let mut v = view();
        // Alpha is first.
        assert_eq!(
            v.handle_key(enter()),
            Act::Run(AppAction::Launch, "org.alpha.app".into())
        );
        assert_eq!(
            v.handle_key(key('f')),
            Act::Run(AppAction::ForceStop, "org.alpha.app".into())
        );
        assert_eq!(
            v.handle_key(key('i')),
            Act::Run(AppAction::AppInfo, "org.alpha.app".into())
        );
        assert_eq!(
            v.handle_key(key('C')),
            Act::Run(AppAction::ClearCache, "org.alpha.app".into())
        );
    }

    #[test]
    fn uninstall_asks_then_runs_or_cancels() {
        let mut v = view();
        assert_eq!(v.handle_key(key('u')), Act::None);
        let Mode::Confirm(c) = &v.mode else {
            panic!("no question")
        };
        assert_eq!(
            (c.action, c.package.as_str()),
            (AppAction::Uninstall, "org.alpha.app")
        );
        assert_eq!(v.handle_key(key('x')), Act::None, "other keys keep asking");
        assert!(matches!(v.mode, Mode::Confirm(_)));
        assert_eq!(
            v.handle_key(key('y')),
            Act::Run(AppAction::Uninstall, "org.alpha.app".into())
        );
        assert!(matches!(v.mode, Mode::List));
        v.handle_key(key('c'));
        assert_eq!(v.handle_key(key('n')), Act::Say("cancelled".into()));
        assert!(matches!(v.mode, Mode::List));
    }

    #[test]
    fn system_and_state_rules() {
        let mut v = view();
        v.handle_key(key('G')); // Zed
        v.selected = v
            .visible()
            .iter()
            .position(|r| r.package == "com.android.settings")
            .unwrap();
        let Act::Say(t) = v.handle_key(key('u')) else {
            panic!("no hint")
        };
        assert!(t.contains("system app"), "{t}");
        // Enabled apps cannot be enabled, disabled ones cannot be disabled or launched.
        assert!(matches!(v.handle_key(key('e')), Act::Say(_)));
        v.selected = v
            .visible()
            .iter()
            .position(|r| r.package == "com.old.app")
            .unwrap();
        assert!(matches!(v.handle_key(key('d')), Act::Say(_)));
        assert!(matches!(v.handle_key(enter()), Act::Say(_)));
        assert_eq!(
            v.handle_key(key('e')),
            Act::Run(AppAction::Enable, "com.old.app".into())
        );
    }

    #[test]
    fn the_install_prompt_types_completes_and_stages() {
        let dir = std::env::temp_dir().join(format!("adbhub-tui-apps-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("app-base.apk"), b"x").unwrap();
        std::fs::write(dir.join("app-de.apk"), b"x").unwrap();
        std::fs::write(dir.join("notes.txt"), b"x").unwrap();
        let c = complete_path(&format!("{}/app-", dir.display()));
        assert_eq!(c.value, format!("{}/app-", dir.display()));
        assert_eq!(c.options, ["app-base.apk", "app-de.apk"]);
        let c = complete_path(&format!("{}/app-b", dir.display()));
        assert_eq!(c.value, format!("{}/app-base.apk", dir.display()));
        assert!(c.options.is_empty());
        let c = complete_path(&format!("{}/s", dir.display()));
        assert_eq!(c.value, format!("{}/sub/", dir.display()));
        assert!(
            complete_path(&format!("{}/n", dir.display()))
                .value
                .ends_with("/n"),
            "txt files are not offered"
        );

        let mut v = view();
        v.handle_key(key('I'));
        assert!(matches!(v.mode, Mode::Path(_)));
        for ch in dir.display().to_string().chars() {
            v.handle_key(key(ch));
        }
        // A folder stages its APKs, sorted.
        let Act::Stage(files) = v.handle_key(enter()) else {
            panic!("not staged")
        };
        assert_eq!(
            files.iter().map(|f| short(f)).collect::<Vec<_>>(),
            ["app-base.apk", "app-de.apk"]
        );
        // A wrong path stays in the prompt with the reason.
        v.mode = Mode::Path(PathPrompt {
            text: format!("{}/notes.txt", dir.display()),
            ..Default::default()
        });
        assert_eq!(v.handle_key(enter()), Act::None);
        let Mode::Path(p) = &v.mode else {
            panic!("left the prompt")
        };
        assert!(p.error.as_deref().unwrap().contains("not an APK"));
        assert!(expand_paths("").is_err());
        assert!(expand_paths("/nonexistent/x.apk").is_err());
        v.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(matches!(v.mode, Mode::List));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_review_installs_discards_and_toggles() {
        let mut v = view();
        let up = |problems: &[&str]| UploadInfo {
            token: "t1".into(),
            name: "x.apk".into(),
            size: 1,
            packages: vec![pkg(Relation::Downgrade, problems)],
        };
        v.mode = Mode::Review(Review {
            uploads: vec![up(&[])],
            opts: InstallOpts {
                replace: true,
                downgrade: false,
                grant: false,
            },
        });
        assert_eq!(v.handle_key(key('d')), Act::None);
        assert_eq!(v.handle_key(key('g')), Act::None);
        let opts = InstallOpts {
            replace: true,
            downgrade: true,
            grant: true,
        };
        assert_eq!(
            v.handle_key(key('y')),
            Act::Install(vec!["t1".into()], opts)
        );
        assert!(matches!(v.mode, Mode::Installing));
        // Nothing happens while installing; a finished install goes back on any key.
        assert_eq!(v.handle_key(key('y')), Act::None);
        let review = Review {
            uploads: vec![up(&[])],
            opts: InstallOpts::default(),
        };
        v.mode = Mode::Done(Done {
            results: vec![],
            review: review.clone(),
        });
        assert_eq!(v.handle_key(key('x')), Act::Finish(vec!["t1".into()]));
        // A refused downgrade goes back to the dialog with the option on.
        let refused = InstallResultInfo {
            package: "a.b".into(),
            ok: false,
            retry: Some("downgrade".into()),
            ..Default::default()
        };
        v.mode = Mode::Done(Done {
            results: vec![refused],
            review,
        });
        assert_eq!(v.handle_key(key('d')), Act::None);
        let Mode::Review(r) = &v.mode else {
            panic!("no dialog")
        };
        assert!(r.opts.downgrade);
        // A blocked app cannot be installed.
        v.mode = Mode::Review(Review {
            uploads: vec![up(&["no base APK"])],
            opts: InstallOpts::default(),
        });
        assert_eq!(v.handle_key(key('y')), Act::None);
        assert!(matches!(v.mode, Mode::Review(_)));
        assert_eq!(v.handle_key(key('n')), Act::Discard(vec!["t1".into()]));
    }

    #[test]
    fn esc_cancels_an_upload() {
        let mut v = view();
        v.mode = Mode::Uploading(Uploading {
            files: vec!["a.apk".into()],
            index: 0,
            sent: Arc::default(),
            size: 10,
        });
        assert_eq!(v.handle_key(key('x')), Act::None);
        assert!(matches!(v.mode, Mode::Uploading(_)));
        assert_eq!(
            v.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
            Act::Cancel
        );
        assert!(matches!(v.mode, Mode::List));
    }

    #[test]
    fn renders_every_mode_on_a_small_screen() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;
        let th = Theme {
            st: crate::style::Style::plain(),
        };
        let render = |v: &AppsView, w: u16, h: u16| -> String {
            let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
            t.draw(|f| draw(f, v, None, &th)).unwrap();
            let b = t.backend().buffer().clone();
            (0..h)
                .map(|y| {
                    (0..w)
                        .map(|x| b[(x, y)].symbol().to_owned())
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
                .join("\n")
        };
        let mut v = view();
        let out = render(&v, 60, 14);
        assert!(
            out.contains("Apps · Pixel") && out.contains("Alpha") && out.contains("[disabled"),
            "{out}"
        );
        v.mode = Mode::Confirm(Confirm {
            action: AppAction::Uninstall,
            package: "org.zed.app".into(),
            label: "Zed".into(),
        });
        assert!(render(&v, 60, 14).contains("Uninstall Zed"), "confirm");
        v.mode = Mode::Path(PathPrompt {
            text: "/tmp/x".into(),
            ..Default::default()
        });
        assert!(render(&v, 60, 14).contains("Install from a path"));
        v.mode = Mode::Review(Review {
            uploads: vec![UploadInfo {
                token: "t".into(),
                name: "n".into(),
                size: 1,
                packages: vec![pkg(Relation::Update, &["too old"])],
            }],
            opts: InstallOpts::default(),
        });
        let out = render(&v, 60, 20);
        assert!(
            out.contains("X (com.x.app)") && out.contains("update") || out.contains("too old"),
            "{out}"
        );
        let review = Review {
            uploads: vec![],
            opts: InstallOpts::default(),
        };
        v.mode = Mode::Done(Done {
            results: vec![InstallResultInfo {
                package: "a.b".into(),
                ok: false,
                message: "boom".into(),
                retry: Some("downgrade".into()),
                ..Default::default()
            }],
            review,
        });
        assert!(render(&v, 80, 14).contains("boom"));
    }
}
