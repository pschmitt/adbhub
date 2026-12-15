//! `adbhub tui`: a device picker for the hub or, on a node, for the local socket.

mod view;

use std::io;
use std::time::{Duration, Instant};

use anyhow::Result;
use crossterm::event::{self, Event, KeyEventKind};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;

use crate::cli::HubClient;
use crate::connect::{Session, Tools};
use crate::style::Style;
use view::{Action, Level, Model, Theme};

const REFRESH_EVERY: Duration = Duration::from_secs(5);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(4);

type Term = Terminal<CrosstermBackend<io::Stdout>>;

/// Fetch the devices (and, on a node, their local serials) into the model.
async fn refresh(client: &HubClient, tools: &Tools, m: &mut Model) {
    let fetched = tokio::time::timeout(REQUEST_TIMEOUT, client.devices()).await;
    match fetched {
        Ok(Ok(devices)) => {
            m.error = None;
            m.serials = vec![None; devices.len()];
            if client.is_node()
                && let Ok(session) = Session::new(client.clone(), tools.clone(), false).await
                && let Ok(serials) = session.local_serials(&devices).await
            {
                m.serials = serials;
            }
            m.devices = devices;
            m.clamp();
        }
        Ok(Err(err)) => m.error = Some(format!("{err:#}")),
        Err(_) => m.error = Some("the request timed out".to_owned()),
    }
    m.loaded = true;
}

fn suspend(terminal: &mut Term) -> Result<()> {
    disable_raw_mode()?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    terminal.show_cursor()?;
    Ok(())
}

fn resume(terminal: &mut Term) -> Result<()> {
    enable_raw_mode()?;
    execute!(terminal.backend_mut(), EnterAlternateScreen)?;
    terminal.clear()?;
    Ok(())
}

/// Run `connect`, `scrcpy` or `shell` for the selected device with the terminal
/// handed back, as the same code paths the CLI commands use.
async fn run_action(
    terminal: &mut Term,
    client: &HubClient,
    tools: &Tools,
    action: Action,
    name: &str,
) -> Result<(Level, String)> {
    suspend(terminal)?;
    let result = async {
        let session = Session::new(client.clone(), tools.clone(), false).await?;
        match action {
            Action::Connect => session
                .connect(name)
                .await
                .map(|serial| format!("connected {name} ({serial})")),
            Action::Scrcpy => session
                .scrcpy(name, &[], false)
                .await
                .map(|code| format!("scrcpy for {name} ended ({code})")),
            Action::Shell => session
                .shell_status(name, &[])
                .await
                .map(|code| format!("shell on {name} ended ({code})")),
            _ => Ok(String::new()),
        }
    }
    .await;
    resume(terminal)?;
    Ok(match result {
        Ok(text) => (Level::Ok, text),
        Err(err) => (Level::Err, format!("{err:#}")),
    })
}

pub async fn run_tui(
    base_url: &str,
    token_file: &std::path::Path,
    tools: Tools,
    style: Style,
) -> Result<()> {
    let client = HubClient::new(base_url, token_file);
    let theme = Theme { st: style };
    let mut m = Model {
        endpoint: if client.is_node() {
            format!("node · {base_url}")
        } else {
            base_url.to_owned()
        },
        ..Model::default()
    };

    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let mut terminal = Terminal::new(CrosstermBackend::new(stdout))?;

    let res: Result<()> = async {
        let mut dirty = true;
        let mut last = None::<Instant>;
        loop {
            if last.is_none_or(|t| t.elapsed() >= REFRESH_EVERY) {
                // First paint before the (possibly slow) first fetch.
                if last.is_none() {
                    terminal.draw(|f| view::draw(f, &m, &theme))?;
                }
                refresh(&client, &tools, &mut m).await;
                last = Some(Instant::now());
                dirty = true;
            }
            if dirty {
                terminal.draw(|f| view::draw(f, &m, &theme))?;
                dirty = false;
            }
            // Only the spinner animates; otherwise redraw on input or data alone.
            let animated = !m.loaded || m.error.is_some();
            if !event::poll(Duration::from_millis(if animated { 120 } else { 500 }))? {
                if animated {
                    m.tick += 1;
                    dirty = true;
                }
                continue;
            }
            match event::read()? {
                Event::Key(key) if key.kind != KeyEventKind::Release => {
                    dirty = true;
                    match m.handle_key(key) {
                        Action::Quit => return Ok(()),
                        Action::None => {}
                        Action::Refresh => {
                            m.notify(Level::Info, "refreshing");
                            refresh(&client, &tools, &mut m).await;
                            last = Some(Instant::now());
                            m.notify(Level::Ok, format!("{} devices", m.devices.len()));
                        }
                        act => {
                            let Some(device) = m.selected_device() else {
                                continue;
                            };
                            let name = device.id.clone();
                            let (level, text) =
                                run_action(&mut terminal, &client, &tools, act, &name).await?;
                            m.notify(level, text);
                            refresh(&client, &tools, &mut m).await;
                            last = Some(Instant::now());
                        }
                    }
                }
                Event::Resize(..) => dirty = true,
                _ => {}
            }
        }
    }
    .await;

    suspend(&mut terminal)?;
    res
}
