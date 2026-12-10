use std::{
    collections::BTreeSet,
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
    reload::socket::{announce_tool_change, reload_socket_path},
    storage::open_database,
    tool_policy::{list_tool_rows, set_tool_disabled},
};

struct UpstreamRow {
    namespace: String,
    transport: &'static str,
    enabled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Upstreams,
    Tools,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolRowView {
    pub exposed_name: String,
    pub namespace: String,
    pub hints: Vec<String>,
    pub disabled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToolStateFilter {
    Enabled,
    Disabled,
}

impl ToolStateFilter {
    fn as_str(self) -> &'static str {
        match self {
            Self::Enabled => "enabled",
            Self::Disabled => "disabled",
        }
    }
}

pub struct TuiApp {
    config_path: PathBuf,
    storage_path: PathBuf,
    rows: Vec<UpstreamRow>,
    tool_rows: Vec<ToolRowView>,
    list_state: ListState,
    tool_list_state: ListState,
    tool_namespace_filter: Option<String>,
    tool_hint_filter: Option<String>,
    tool_state_filter: Option<ToolStateFilter>,
    screen: Screen,
    status: String,
}

impl TuiApp {
    pub fn new(config_path: PathBuf) -> Result<Self> {
        let config = load_or_create_config(&config_path)?;
        let storage_path = config.storage.path.clone();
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

        let tool_rows = load_tool_rows(&storage_path)?;
        let mut tool_list_state = ListState::default();
        if !tool_rows.is_empty() {
            tool_list_state.select(Some(0));
        }

        Ok(Self {
            config_path,
            storage_path,
            rows,
            tool_rows,
            list_state,
            tool_list_state,
            tool_namespace_filter: None,
            tool_hint_filter: None,
            tool_state_filter: None,
            screen: Screen::Upstreams,
            status: String::new(),
        })
    }

    pub fn screen(&self) -> Screen {
        self.screen
    }

    pub fn tool_rows(&self) -> &[ToolRowView] {
        &self.tool_rows
    }

    pub fn visible_tool_rows(&self) -> Vec<&ToolRowView> {
        self.visible_tool_indices()
            .into_iter()
            .map(|index| &self.tool_rows[index])
            .collect()
    }

    pub fn tool_namespace_filter(&self) -> Option<&str> {
        self.tool_namespace_filter.as_deref()
    }

    pub fn tool_hint_filter(&self) -> Option<&str> {
        self.tool_hint_filter.as_deref()
    }

    pub fn tool_state_filter(&self) -> Option<&str> {
        self.tool_state_filter.map(ToolStateFilter::as_str)
    }

    pub fn cycle_tool_namespace_filter(&mut self) {
        self.tool_namespace_filter = next_filter_value(
            self.tool_namespace_filter.as_deref(),
            tool_namespaces(&self.tool_rows),
        );
        self.sync_tool_selection();
        self.status = tool_filter_status(
            &self.tool_namespace_filter,
            &self.tool_hint_filter,
            self.tool_state_filter,
        );
    }

    pub fn cycle_tool_hint_filter(&mut self) {
        self.tool_hint_filter = next_filter_value(
            self.tool_hint_filter.as_deref(),
            tool_hints_matching_namespace(&self.tool_rows, self.tool_namespace_filter.as_deref()),
        );
        self.sync_tool_selection();
        self.status = tool_filter_status(
            &self.tool_namespace_filter,
            &self.tool_hint_filter,
            self.tool_state_filter,
        );
    }

    pub fn cycle_tool_state_filter(&mut self) {
        self.tool_state_filter = match self.tool_state_filter {
            None => Some(ToolStateFilter::Enabled),
            Some(ToolStateFilter::Enabled) => Some(ToolStateFilter::Disabled),
            Some(ToolStateFilter::Disabled) => None,
        };
        self.sync_tool_selection();
        self.status = tool_filter_status(
            &self.tool_namespace_filter,
            &self.tool_hint_filter,
            self.tool_state_filter,
        );
    }

    pub fn reset_tool_filters(&mut self) {
        self.tool_namespace_filter = None;
        self.tool_hint_filter = None;
        self.tool_state_filter = None;
        self.sync_tool_selection();
        self.status = "tool filters reset".to_string();
    }

    pub fn next_screen(&mut self) {
        self.screen = match self.screen {
            Screen::Upstreams => Screen::Tools,
            Screen::Tools => Screen::Upstreams,
        };
    }

    fn selected_index(&self) -> Option<usize> {
        self.list_state.selected()
    }

    fn move_selection(&mut self, delta: isize) {
        match self.screen {
            Screen::Upstreams => move_list_selection(&mut self.list_state, self.rows.len(), delta),
            Screen::Tools => {
                let visible_len = self.visible_tool_indices().len();
                move_list_selection(&mut self.tool_list_state, visible_len, delta)
            }
        }
    }

    pub fn toggle_selected(&mut self) -> Result<()> {
        match self.screen {
            Screen::Upstreams => self.toggle_selected_upstream(),
            Screen::Tools => self.toggle_selected_tool(),
        }
    }

    fn toggle_selected_upstream(&mut self) -> Result<()> {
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

    fn selected_tool_index(&self) -> Option<usize> {
        let selected = self.tool_list_state.selected()?;
        self.visible_tool_indices().get(selected).copied()
    }

    fn toggle_selected_tool(&mut self) -> Result<()> {
        let Some(index) = self.selected_tool_index() else {
            return Ok(());
        };

        let row = &mut self.tool_rows[index];
        let next = !row.disabled;
        let connection = open_database(&self.storage_path)?;
        set_tool_disabled(&connection, &row.exposed_name, next)?;
        announce_tool_change(&reload_socket_path(&self.config_path));
        row.disabled = next;
        self.status = format!(
            "{} {}",
            row.exposed_name,
            if next { "disabled" } else { "enabled" }
        );
        Ok(())
    }

    fn visible_tool_indices(&self) -> Vec<usize> {
        self.tool_rows
            .iter()
            .enumerate()
            .filter_map(|(index, row)| self.tool_row_matches(row).then_some(index))
            .collect()
    }

    fn tool_row_matches(&self, row: &ToolRowView) -> bool {
        if let Some(namespace) = &self.tool_namespace_filter {
            if row.namespace != *namespace {
                return false;
            }
        }

        if let Some(hint) = &self.tool_hint_filter {
            if !row.hints.iter().any(|row_hint| row_hint == hint) {
                return false;
            }
        }

        if let Some(state) = self.tool_state_filter {
            let matches = match state {
                ToolStateFilter::Enabled => !row.disabled,
                ToolStateFilter::Disabled => row.disabled,
            };
            if !matches {
                return false;
            }
        }

        true
    }

    fn sync_tool_selection(&mut self) {
        let visible_len = self.visible_tool_indices().len();
        if visible_len == 0 {
            self.tool_list_state.select(None);
            return;
        }

        let selected = self
            .tool_list_state
            .selected()
            .unwrap_or(0)
            .min(visible_len - 1);
        self.tool_list_state.select(Some(selected));
    }
}

fn load_tool_rows(storage_path: &Path) -> Result<Vec<ToolRowView>> {
    let connection = open_database(storage_path)?;
    list_tool_rows(&connection).map(|rows| {
        rows.into_iter()
            .map(|row| ToolRowView {
                exposed_name: row.exposed_name,
                namespace: row.namespace,
                hints: row.hints,
                disabled: row.disabled,
            })
            .collect()
    })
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
        terminal
            .draw(|frame| draw(frame, app))
            .map_err(tui_io_error)?;

        if let Event::Key(key) = event::read().map_err(tui_io_error)? {
            if key.kind != KeyEventKind::Press {
                continue;
            }

            match key.code {
                KeyCode::Char('q') | KeyCode::Esc => break,
                KeyCode::Tab => app.next_screen(),
                KeyCode::Char('j') | KeyCode::Down => app.move_selection(1),
                KeyCode::Char('k') | KeyCode::Up => app.move_selection(-1),
                KeyCode::Char('s') if app.screen == Screen::Tools => {
                    app.cycle_tool_namespace_filter()
                }
                KeyCode::Char('h') if app.screen == Screen::Tools => app.cycle_tool_hint_filter(),
                KeyCode::Char('e') if app.screen == Screen::Tools => app.cycle_tool_state_filter(),
                KeyCode::Char('r') if app.screen == Screen::Tools => app.reset_tool_filters(),
                KeyCode::Char(' ') | KeyCode::Enter => app.toggle_selected()?,
                KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => break,
                _ => {}
            }
        }
    }

    Ok(())
}

fn move_list_selection(state: &mut ListState, len: usize, delta: isize) {
    if len == 0 {
        return;
    }

    let current = state.selected().unwrap_or(0);
    let next = if delta.is_negative() {
        current.saturating_sub(delta.unsigned_abs())
    } else {
        (current + delta as usize).min(len - 1)
    };
    state.select(Some(next));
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
    match app.screen {
        Screen::Upstreams => draw_upstream_list(frame, app, area),
        Screen::Tools => draw_tool_list(frame, app, area),
    }
}

fn draw_upstream_list(frame: &mut Frame, app: &mut TuiApp, area: Rect) {
    let items: Vec<ListItem> = app
        .rows
        .iter()
        .map(|row| {
            let checkbox = if row.enabled { "[x]" } else { "[ ]" };
            let line = Line::from(vec![
                Span::raw(format!("{checkbox} ")),
                Span::styled(
                    &row.namespace,
                    Style::default().add_modifier(Modifier::BOLD),
                ),
                Span::raw(format!("  {}", row.transport)),
            ]);
            ListItem::new(line)
        })
        .collect();

    let title = format!(" mcplease — {} ", app.config_path.display());
    let list = List::new(items)
        .block(Block::default().borders(Borders::ALL).title(title))
        .highlight_style(
            Style::default()
                .bg(Color::Blue)
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        )
        .highlight_symbol("▸ ");

    frame.render_stateful_widget(list, area, &mut app.list_state);
}

fn draw_tool_list(frame: &mut Frame, app: &mut TuiApp, area: Rect) {
    let items: Vec<ListItem> = app
        .visible_tool_rows()
        .into_iter()
        .map(|row| {
            let checkbox = if row.disabled { "[ ]" } else { "[x]" };
            let line = Line::from(vec![
                Span::raw(format!("{checkbox} ")),
                Span::styled(
                    row.exposed_name.clone(),
                    Style::default().add_modifier(Modifier::BOLD),
                ),
                Span::raw(format!("  {}", row.namespace)),
                Span::raw(format_tool_hints(&row.hints)),
            ]);
            ListItem::new(line)
        })
        .collect();

    let title = format!(" mcplease tools — {} ", app.config_path.display());
    let list = List::new(items)
        .block(Block::default().borders(Borders::ALL).title(title))
        .highlight_style(
            Style::default()
                .bg(Color::Blue)
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        )
        .highlight_symbol("▸ ");

    frame.render_stateful_widget(list, area, &mut app.tool_list_state);
}

fn next_filter_value(current: Option<&str>, values: Vec<String>) -> Option<String> {
    if values.is_empty() {
        return None;
    }

    let next_index = current
        .and_then(|current| values.iter().position(|value| value == current))
        .map_or(0, |index| index + 1);
    values.get(next_index).cloned()
}

fn tool_namespaces(rows: &[ToolRowView]) -> Vec<String> {
    rows.iter()
        .map(|row| row.namespace.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn tool_hints_matching_namespace(
    rows: &[ToolRowView],
    namespace_filter: Option<&str>,
) -> Vec<String> {
    rows.iter()
        .filter(|row| namespace_filter.is_none_or(|namespace| row.namespace == namespace))
        .flat_map(|row| row.hints.iter().cloned())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn format_tool_hints(hints: &[String]) -> String {
    if hints.is_empty() {
        String::new()
    } else {
        format!("  {}", hints.join(", "))
    }
}

fn draw_footer(frame: &mut Frame, app: &TuiApp, area: Rect) {
    let screen = match app.screen {
        Screen::Upstreams => "upstreams",
        Screen::Tools => "tools",
    };
    let help = if app.screen == Screen::Tools {
        format!(
            "tab: screen ({screen})  j/k ↑↓: move  s: server  h: hint  e: enabled  r: reset  space/enter: toggle  q: quit{}",
            format_tool_filter_footer(app)
        )
    } else {
        format!("tab: screen ({screen})  j/k ↑↓: move  space/enter: toggle  q: quit")
    };
    let text = if app.screen == Screen::Tools && app.tool_rows.is_empty() && app.status.is_empty() {
        "tab: screen (tools)  q: quit  |  no tools discovered yet".to_string()
    } else if app.screen == Screen::Tools
        && app.visible_tool_indices().is_empty()
        && app.status.is_empty()
    {
        format!("{help}  |  no tools match filters")
    } else if app.status.is_empty() {
        help
    } else {
        format!("{help}  |  {}", app.status)
    };
    let footer = Paragraph::new(text);
    frame.render_widget(footer, area);
}

fn tui_io_error(source: io::Error) -> McpleaseError {
    McpleaseError::InvalidConfig(format!("tui error: {source}"))
}

fn tool_filter_status(
    namespace_filter: &Option<String>,
    hint_filter: &Option<String>,
    state_filter: Option<ToolStateFilter>,
) -> String {
    match (
        namespace_filter.as_deref(),
        hint_filter.as_deref(),
        state_filter,
    ) {
        (None, None, None) => "tool filters off".to_string(),
        (namespace, hint, state) => format!(
            "tool filter: server={} hint={} state={}",
            namespace.unwrap_or("all"),
            hint.unwrap_or("all"),
            state.map(ToolStateFilter::as_str).unwrap_or("all")
        ),
    }
}

fn format_tool_filter_footer(app: &TuiApp) -> String {
    match (
        app.tool_namespace_filter.as_deref(),
        app.tool_hint_filter.as_deref(),
        app.tool_state_filter,
    ) {
        (None, None, None) => String::new(),
        (namespace, hint, state) => format!(
            "  filter: server={} hint={} state={}",
            namespace.unwrap_or("all"),
            hint.unwrap_or("all"),
            state.map(ToolStateFilter::as_str).unwrap_or("all")
        ),
    }
}
