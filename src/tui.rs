use std::io;
use std::time::Duration;

use anyhow::Result;
use crossterm::event::{self, Event, KeyCode, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Direction, Layout};
use ratatui::style::{Color, Modifier, Style};
use ratatui::widgets::{Block, Borders, Cell, Paragraph, Row, Table, TableState};

use crate::adb::DeviceView;
use crate::cli::HubClient;

pub async fn run_tui(base_url: &str, token_file: &std::path::Path) -> Result<()> {
    let client = HubClient::new(base_url, token_file);
    let mut devices = client.devices().await.unwrap_or_default();
    let mut state = TableState::default();
    if !devices.is_empty() {
        state.select(Some(0));
    }
    let mut status_msg = format!("Connected to {base_url} — r: refresh, q: quit");

    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let res = loop {
        terminal.draw(|f| draw_ui(f, &devices, &mut state, &status_msg))?;

        if event::poll(Duration::from_millis(250))?
            && let Event::Key(key) = event::read()?
        {
            match (key.code, key.modifiers) {
                (KeyCode::Char('q'), _)
                | (KeyCode::Char('c'), KeyModifiers::CONTROL)
                | (KeyCode::Esc, _) => break Ok(()),
                (KeyCode::Char('j') | KeyCode::Down, _) => {
                    if !devices.is_empty() {
                        let next = state
                            .selected()
                            .map(|i| (i + 1) % devices.len())
                            .unwrap_or(0);
                        state.select(Some(next));
                    }
                }
                (KeyCode::Char('k') | KeyCode::Up, _) => {
                    if !devices.is_empty() {
                        let prev = state
                            .selected()
                            .map(|i| (i + devices.len() - 1) % devices.len())
                            .unwrap_or(0);
                        state.select(Some(prev));
                    }
                }
                (KeyCode::Char('r'), _) => match client.devices().await {
                    Ok(list) => {
                        devices = list;
                        if state.selected().is_none() && !devices.is_empty() {
                            state.select(Some(0));
                        }
                        status_msg = format!("Refreshed ({} devices)", devices.len());
                    }
                    Err(err) => status_msg = format!("Refresh failed: {err}"),
                },
                _ => {}
            }
        }
    };

    disable_raw_mode()?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    terminal.show_cursor()?;
    res
}

fn draw_ui(
    f: &mut ratatui::Frame<'_>,
    devices: &[DeviceView],
    table_state: &mut TableState,
    status: &str,
) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(5), Constraint::Length(3)])
        .split(f.area());

    let header = Row::new(["Device", "State", "Transport", "Model", "Proxy", "Serial"])
        .style(
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        )
        .bottom_margin(1);

    let rows = devices.iter().map(|d| {
        let state_style = if d.online {
            Style::default().fg(Color::Green)
        } else {
            Style::default().fg(Color::DarkGray)
        };
        Row::new(vec![
            Cell::from(d.id.as_str()),
            Cell::from(d.state.as_str()).style(state_style),
            Cell::from(d.transport.as_deref().unwrap_or("-")),
            Cell::from(d.model.as_deref().unwrap_or("-")),
            Cell::from(
                d.proxy_port
                    .map(|p| format!(":{p}"))
                    .unwrap_or_else(|| "-".to_owned()),
            ),
            Cell::from(d.serial.as_deref().unwrap_or("-")),
        ])
    });

    let table = Table::new(
        rows,
        [
            Constraint::Length(14),
            Constraint::Length(10),
            Constraint::Length(10),
            Constraint::Length(18),
            Constraint::Length(8),
            Constraint::Min(18),
        ],
    )
    .header(header)
    .block(Block::default().title(" adbhub ").borders(Borders::ALL))
    .row_highlight_style(Style::default().add_modifier(Modifier::REVERSED));

    f.render_stateful_widget(table, chunks[0], table_state);

    let footer =
        Paragraph::new(status).block(Block::default().borders(Borders::ALL).title(" status "));
    f.render_widget(footer, chunks[1]);
}
