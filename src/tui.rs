use std::{
    io,
    path::{Path, PathBuf},
};

use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::{
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, List, ListItem, ListState, Paragraph},
    Frame, Terminal,
};
use std::io::Stdout;

use crate::{
    config::{load_or_create_config, set_upstream_enabled, UpstreamConfig},
    error::{McpleaseError, Result},
};

struct UpstreamRow {
    namespace: String,
    transport: &'static str,
    enabled: bool,
}

struct TuiApp {
    config_path: PathBuf,
    rows: Vec<UpstreamRow>,
    list_state: ListState,
    status: String,
}

impl TuiApp {
    fn new(config_path: PathBuf) -> Result<Self> {
        let config = load_or_create_config(&config_path)?;
        let rows: Vec<UpstreamRow> = config
            .upstreams
            .into_iter()
            .map(|(namespace, upstream)| UpstreamRow {
                namespace,
                transport: match upstream {
                    UpstreamConfig::Http(_) => "http",
                    UpstreamConfig::Stdio(_) => "stdio",
                },
                enabled: upstream.enabled(),
            })
            .collect();

        let mut list_state = ListState::default();
        if !rows.is_empty() {
            list_state.select(Some(0));
        }

        Ok(Self {
            config_path,
            rows,
            list_state,
            status: String::new(),
        })
    }

    fn selected_index(&self) -> Option<usize> {
        self.list_state.selected()
    }

    fn move_selection(&mut self, delta: isize) {
        if self.rows.is_empty() {
            return;
        }

        let current = self.selected_index().unwrap_or(0);
        let len = self.rows.len();
        let next = if delta.is_negative() {
            current.saturating_sub(delta.unsigned_abs())
        } else {
            (current + delta as usize).min(len - 1)
        };
        self.list_state.select(Some(next));
    }

    fn toggle_selected(&mut self) -> Result<()> {
        let Some(index) = self.selected_index() else {
            return Ok(());
        };

        let row = &mut self.rows[index];
        let next = !row.enabled;
        set_upstream_enabled(&self.config_path, &row.namespace, next)?;
        row.enabled = next;
        self.status = format!(
            "{} {}",
            row.namespace,
            if next { "enabled" } else { "disabled" }
        );
        Ok(())
    }
}

pub fn run(config_path: &Path) -> Result<()> {
    let mut terminal = setup_terminal()?;
    let mut app = TuiApp::new(config_path.to_path_buf())?;
    let result = run_loop(&mut terminal, &mut app);
    restore_terminal(terminal)?;
    result
}

fn setup_terminal() -> Result<Terminal<CrosstermBackend<Stdout>>> {
    enable_raw_mode().map_err(tui_io_error)?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen).map_err(tui_io_error)?;
    let backend = CrosstermBackend::new(stdout);
    Terminal::new(backend).map_err(tui_io_error)
}

fn restore_terminal(mut terminal: Terminal<CrosstermBackend<Stdout>>) -> Result<()> {
    disable_raw_mode().map_err(tui_io_error)?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen).map_err(tui_io_error)?;
    terminal.show_cursor().map_err(tui_io_error)
}

fn run_loop(terminal: &mut Terminal<CrosstermBackend<Stdout>>, app: &mut TuiApp) -> Result<()> {
    loop {
        terminal.draw(|frame| draw(frame, app)).map_err(tui_io_error)?;

        if let Event::Key(key) = event::read().map_err(tui_io_error)? {
            if key.kind != KeyEventKind::Press {
                continue;
            }

            match key.code {
                KeyCode::Char('q') | KeyCode::Esc => break,
                KeyCode::Char('j') | KeyCode::Down => app.move_selection(1),
                KeyCode::Char('k') | KeyCode::Up => app.move_selection(-1),
                KeyCode::Char(' ') | KeyCode::Enter => app.toggle_selected()?,
                KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => break,
                _ => {}
            }
        }
    }

    Ok(())
}

fn draw(frame: &mut Frame, app: &mut TuiApp) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(3), Constraint::Length(2)])
        .split(frame.area());

    draw_list(frame, app, chunks[0]);
    draw_footer(frame, app, chunks[1]);
}

fn draw_list(frame: &mut Frame, app: &mut TuiApp, area: Rect) {
    let items: Vec<ListItem> = app
        .rows
        .iter()
        .map(|row| {
            let checkbox = if row.enabled { "[x]" } else { "[ ]" };
            let line = Line::from(vec![
                Span::raw(format!("{checkbox} ")),
                Span::styled(&row.namespace, Style::default().add_modifier(Modifier::BOLD)),
                Span::raw(format!("  {}", row.transport)),
            ]);
            ListItem::new(line)
        })
        .collect();

    let title = format!(" mcplease — {} ", app.config_path.display());
    let list = List::new(items)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(title),
        )
        .highlight_style(
            Style::default()
                .bg(Color::Blue)
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        )
        .highlight_symbol("▸ ");

    frame.render_stateful_widget(list, area, &mut app.list_state);
}

fn draw_footer(frame: &mut Frame, app: &TuiApp, area: Rect) {
    let help = "j/k ↑↓: move  space/enter: toggle  q: quit";
    let text = if app.status.is_empty() {
        help.to_string()
    } else {
        format!("{help}  |  {}", app.status)
    };
    let footer = Paragraph::new(text);
    frame.render_widget(footer, area);
}

fn tui_io_error(source: io::Error) -> McpleaseError {
    McpleaseError::InvalidConfig(format!("tui error: {source}"))
}
