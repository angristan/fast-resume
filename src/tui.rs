use std::io::{self, Stdout};
use std::panic;
use std::sync::Once;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::Result;
use crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyEventKind, MouseButton, MouseEvent,
    MouseEventKind,
};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::Rect;

use crate::index::{INDEX_REFRESH_BATCH_SIZE, SessionIndex};
use crate::search::SearchEngine;

mod images;
mod input;
mod layout;
mod mouse;
mod preview;
mod render;
mod state;
mod text;
mod theme;

use images::AgentImages;
use input::handle_key;
use layout::ScrollTarget;
use render::draw;
use state::{AppState, ScanMessage, SearchPage, SearchRequest, handle_scan_message};

pub use images::ImageProtocol;
pub use theme::ThemeMode;

pub enum TuiExit {
    Quit,
    Resume {
        command: Vec<String>,
        directory: String,
    },
}

pub fn run_tui(
    query: String,
    agent_filter: Option<String>,
    directory_filter: Option<String>,
    yolo: bool,
    image_protocol: Option<ImageProtocol>,
    theme_mode: ThemeMode,
) -> Result<TuiExit> {
    let theme = theme_mode.resolve();
    let engine = SearchEngine::open_default()?;
    let (scan_tx, scan_rx) = mpsc::channel();
    thread::spawn(move || {
        let start = Instant::now();
        let progress_tx = scan_tx.clone();
        let refreshed = SessionIndex::open_default().and_then(|index| {
            index.refresh_incremental_streaming(INDEX_REFRESH_BATCH_SIZE, |summary| {
                let _ = progress_tx.send(ScanMessage::Progress {
                    elapsed: start.elapsed(),
                    new_or_modified: summary.new_or_modified,
                    deleted: summary.deleted,
                    total: summary.sessions,
                });
            })
        });
        let message = match refreshed {
            Ok(summary) => ScanMessage::Finished {
                elapsed: start.elapsed(),
                new_or_modified: summary.new_or_modified,
                deleted: summary.deleted,
                total: summary.sessions,
            },
            Err(error) => ScanMessage::Failed {
                elapsed: start.elapsed(),
                error: format!("{error:#}"),
            },
        };
        let _ = scan_tx.send(message);
    });

    install_panic_hook();
    let mut terminal = setup_terminal()?;
    let images = image_protocol.and_then(AgentImages::load);
    let mut state = AppState::new(
        query,
        agent_filter,
        directory_filter,
        yolo,
        engine,
        images,
        theme,
    );
    let result = run_loop(&mut terminal, &mut state, scan_rx);
    restore_terminal(&mut terminal)?;
    result
}

fn run_loop(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    state: &mut AppState,
    scan_rx: Receiver<ScanMessage>,
) -> Result<TuiExit> {
    let (search_tx, search_rx) = spawn_search_worker(state.engine.clone());
    let mut needs_draw = true;
    let mut last_scroll_step = Instant::now();
    loop {
        let mut latest_scan_message = None;
        while let Ok(message) = scan_rx.try_recv() {
            let finished = matches!(
                message,
                ScanMessage::Finished { .. } | ScanMessage::Failed { .. }
            );
            latest_scan_message = Some(message);
            if finished {
                break;
            }
        }
        if let Some(message) = latest_scan_message {
            handle_scan_message(state, message);
            start_search_if_requested(state, &search_tx);
            needs_draw = true;
        }

        while let Ok(result) = search_rx.try_recv() {
            let applied = match result.visible {
                Ok(visible) => state.apply_search_result(
                    result.generation,
                    visible,
                    result.elapsed_ms,
                    result.preserve_selection.as_ref(),
                ),
                Err(error) => state.apply_search_error(result.generation, &error),
            };
            if applied {
                needs_draw = true;
            }
        }
        if state.load_more_if_needed() {
            start_search_if_requested(state, &search_tx);
        }

        if state.expire_status(Instant::now()) {
            needs_draw = true;
        }

        if state.preview_scrolling() && last_scroll_step.elapsed() >= FRAME_INTERVAL {
            state.step_preview_scroll();
            last_scroll_step = Instant::now();
            needs_draw = true;
        }

        if needs_draw {
            terminal.draw(|frame| draw(frame, state))?;
            // The screen may have changed under a still pointer. Draw again
            // when that moves a hover highlight.
            needs_draw = mouse::refresh_hover(state);
        }
        mouse::sync_pointer(state, &mut io::stdout())?;

        let timeout = if state.preview_scrolling() {
            FRAME_INTERVAL.saturating_sub(last_scroll_step.elapsed())
        } else {
            IDLE_POLL_INTERVAL
        };
        if !event::poll(timeout)? {
            continue;
        }
        // Handle every queued event before the next draw, so a burst of
        // trackpad scroll events costs one frame instead of one per event.
        // The time bound keeps a stream of events from delaying the frame.
        let batch_start = Instant::now();
        loop {
            if let Some(exit) =
                handle_event(terminal, state, event::read()?, &search_tx, &mut needs_draw)?
            {
                return Ok(exit);
            }
            if batch_start.elapsed() >= FRAME_INTERVAL || !event::poll(Duration::ZERO)? {
                break;
            }
        }
    }
}

/// Time between animation frames while the preview glides to a new offset.
const FRAME_INTERVAL: Duration = Duration::from_millis(16);
/// How long the loop waits for input when nothing animates.
const IDLE_POLL_INTERVAL: Duration = Duration::from_millis(24);

fn handle_event(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    state: &mut AppState,
    event: Event,
    search_tx: &Sender<SearchRequest>,
    needs_draw: &mut bool,
) -> Result<Option<TuiExit>> {
    match event {
        // Terminals using the Kitty keyboard protocol also emit
        // Release/Repeat events; acting on them doubles keystrokes.
        Event::Key(key) if key.kind == KeyEventKind::Press => {
            if let Some(exit) = handle_key(state, key)? {
                return Ok(Some(exit));
            }
            start_search_if_requested(state, search_tx);
            *needs_draw = true;
        }
        Event::Resize(_, _) => {
            terminal.autoresize()?;
            *needs_draw = true;
        }
        Event::Mouse(mouse) => {
            let size = terminal.size()?;
            let area = Rect::new(0, 0, size.width, size.height);
            match handle_mouse(state, mouse, area, Instant::now())? {
                MouseOutcome::Exit(exit) => return Ok(Some(exit)),
                MouseOutcome::Changed => {
                    start_search_if_requested(state, search_tx);
                    *needs_draw = true;
                }
                MouseOutcome::Ignored => {}
            }
        }
        _ => {}
    }
    Ok(None)
}

struct SearchResult {
    generation: u64,
    visible: std::result::Result<SearchPage, String>,
    elapsed_ms: f64,
    preserve_selection: Option<(String, String)>,
}

fn start_search_if_requested(state: &mut AppState, tx: &Sender<SearchRequest>) {
    let Some(request) = state.take_search_request() else {
        return;
    };
    let _ = tx.send(request);
}

fn spawn_search_worker(engine: SearchEngine) -> (Sender<SearchRequest>, Receiver<SearchResult>) {
    let (request_tx, request_rx) = mpsc::channel::<SearchRequest>();
    let (result_tx, result_rx) = mpsc::channel::<SearchResult>();
    thread::spawn(move || {
        let mut engine = engine;
        while let Ok(request) = request_rx.recv() {
            let result = run_search(&mut engine, latest_search_request(&request_rx, request));
            if result_tx.send(result).is_err() {
                break;
            }
        }
    });
    (request_tx, result_rx)
}

fn latest_search_request(
    request_rx: &Receiver<SearchRequest>,
    mut request: SearchRequest,
) -> SearchRequest {
    let mut reload_index = request.reload_index;
    while let Ok(latest) = request_rx.try_recv() {
        reload_index |= latest.reload_index;
        request = latest;
    }
    request.reload_index = reload_index;
    request
}

fn run_search(engine: &mut SearchEngine, request: SearchRequest) -> SearchResult {
    let start = Instant::now();
    let visible = (|| {
        if request.reload_index {
            engine.reload()?;
        }
        let (sessions, total) = engine.search_result_with_total(
            &request.query,
            request.agent_filter.as_deref(),
            request.directory_filter.as_deref(),
            request.limit,
        )?;
        anyhow::Ok(SearchPage { sessions, total })
    })()
    .map_err(|error| format!("{error:#}"));
    let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
    SearchResult {
        generation: request.generation,
        visible,
        elapsed_ms,
        preserve_selection: request.preserve_selection,
    }
}

const MOUSE_SCROLL_LINES: isize = 3;

enum MouseOutcome {
    Ignored,
    Changed,
    Exit(TuiExit),
}

fn handle_mouse(
    state: &mut AppState,
    mouse: MouseEvent,
    area: Rect,
    now: Instant,
) -> Result<MouseOutcome> {
    let delta = match mouse.kind {
        MouseEventKind::Down(MouseButton::Left) => {
            return Ok(
                match mouse::handle_click(state, mouse.column, mouse.row, now)? {
                    Some(exit) => MouseOutcome::Exit(exit),
                    None => MouseOutcome::Changed,
                },
            );
        }
        MouseEventKind::Moved => {
            return Ok(if mouse::handle_move(state, mouse.column, mouse.row) {
                MouseOutcome::Changed
            } else {
                MouseOutcome::Ignored
            });
        }
        MouseEventKind::ScrollUp => -MOUSE_SCROLL_LINES,
        MouseEventKind::ScrollDown => MOUSE_SCROLL_LINES,
        _ => return Ok(MouseOutcome::Ignored),
    };
    if state.modal.is_some() || state.show_help {
        return Ok(MouseOutcome::Ignored);
    }

    match layout::scroll_target(area, state.show_preview, mouse.column, mouse.row) {
        Some(ScrollTarget::Results) => state.move_selection(delta),
        Some(ScrollTarget::Preview) => state.scroll_preview(delta),
        None => return Ok(MouseOutcome::Ignored),
    }
    Ok(MouseOutcome::Changed)
}

/// Restore the terminal before the default panic handler runs. Without this,
/// the panic message prints into the alternate screen and is erased, and the
/// shell is left in raw mode.
fn install_panic_hook() {
    static HOOK: Once = Once::new();
    HOOK.call_once(|| {
        let original = panic::take_hook();
        panic::set_hook(Box::new(move |info| {
            restore_terminal_modes();
            original(info);
        }));
    });
}

fn restore_terminal_modes() {
    let mut stdout = io::stdout();
    mouse::reset_pointer(&mut stdout);
    let _ = execute!(
        stdout,
        DisableMouseCapture,
        LeaveAlternateScreen,
        crossterm::cursor::Show
    );
    let _ = disable_raw_mode();
}

fn setup_terminal() -> Result<Terminal<CrosstermBackend<Stdout>>> {
    let mut guard = TerminalSetupGuard::default();
    enable_raw_mode()?;
    guard.raw_mode = true;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    guard.alternate_screen = true;
    execute!(stdout, EnableMouseCapture)?;
    guard.mouse_capture = true;
    let backend = CrosstermBackend::new(stdout);
    let terminal = Terminal::new(backend)?;
    guard.disarm();
    Ok(terminal)
}

#[derive(Default)]
struct TerminalSetupGuard {
    raw_mode: bool,
    alternate_screen: bool,
    mouse_capture: bool,
}

impl TerminalSetupGuard {
    fn disarm(&mut self) {
        self.raw_mode = false;
        self.alternate_screen = false;
        self.mouse_capture = false;
    }
}

impl Drop for TerminalSetupGuard {
    fn drop(&mut self) {
        let mut stdout = io::stdout();
        if self.mouse_capture {
            let _ = execute!(stdout, DisableMouseCapture);
        }
        if self.alternate_screen {
            let _ = execute!(stdout, LeaveAlternateScreen);
        }
        if self.raw_mode {
            let _ = disable_raw_mode();
        }
    }
}

fn restore_terminal(terminal: &mut Terminal<CrosstermBackend<Stdout>>) -> Result<()> {
    mouse::reset_pointer(terminal.backend_mut());
    disable_raw_mode()?;
    execute!(
        terminal.backend_mut(),
        DisableMouseCapture,
        LeaveAlternateScreen
    )?;
    terminal.show_cursor()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use chrono::{Duration as ChronoDuration, Local};
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseEvent, MouseEventKind};
    use ratatui::layout::Rect;
    use tempfile::tempdir;

    use crate::index::SessionIndex;
    use crate::model::Session;
    use crate::search::SearchEngine;

    use super::input::handle_key;
    use super::state::{AppState, NOTICE_DURATION, PENDING_SEARCH_STATUS, SearchRequest};
    use super::theme::Theme;

    fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, modifiers)
    }

    fn mouse(kind: MouseEventKind, column: u16, row: u16) -> MouseEvent {
        MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        }
    }

    /// Sends a mouse event and returns whether it changed anything.
    fn send_mouse(state: &mut AppState, event: MouseEvent, area: Rect) -> bool {
        let outcome = super::handle_mouse(state, event, area, std::time::Instant::now()).unwrap();
        matches!(outcome, super::MouseOutcome::Changed)
    }

    fn search_request(generation: u64, query: &str) -> SearchRequest {
        SearchRequest {
            generation,
            query: query.to_string(),
            agent_filter: None,
            directory_filter: None,
            preserve_selection: None,
            reload_index: false,
            limit: super::state::RESULTS_PAGE,
        }
    }

    fn session(id: &str) -> Session {
        session_in(id, "/tmp/fast-resume")
    }

    fn session_in(id: &str, directory: &str) -> Session {
        session_for_agent(id, "codex", directory)
    }

    fn session_for_agent(id: &str, agent: &str, directory: &str) -> Session {
        Session::new(
            id,
            agent,
            format!("Session {id}"),
            directory,
            Local::now(),
            "message",
            1,
        )
    }

    fn test_state(sessions: Vec<Session>) -> AppState {
        test_state_with_directory_filter(sessions, None)
    }

    #[test]
    fn preview_cache_refreshes_when_session_content_changes() {
        let state = test_state(Vec::new());
        let mut session = session("preview-1");
        session.content = "first version of the content".to_string();
        session.mtime = 1.0;

        let first = state.preview_lines(&session);
        let cached = state.preview_lines(&session);
        assert_eq!(format!("{first:?}"), format!("{cached:?}"));

        session.content = "second version of the content".to_string();
        session.mtime = 2.0;
        let refreshed = state.preview_lines(&session);
        assert!(format!("{refreshed:?}").contains("second version"));
    }

    #[test]
    fn pending_search_requests_coalesce_to_latest() {
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(search_request(2, "second")).unwrap();
        tx.send(search_request(3, "third")).unwrap();

        let latest = super::latest_search_request(&rx, search_request(1, "first"));

        assert_eq!(latest.generation, 3);
        assert_eq!(latest.query, "third");
    }

    #[test]
    fn coalesced_search_requests_preserve_reload() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut refresh = search_request(2, "second");
        refresh.reload_index = true;
        tx.send(refresh).unwrap();
        tx.send(search_request(3, "third")).unwrap();

        let latest = super::latest_search_request(&rx, search_request(1, "first"));

        assert_eq!(latest.generation, 3);
        assert_eq!(latest.query, "third");
        assert!(latest.reload_index);
    }

    fn test_state_with_directory_filter(
        sessions: Vec<Session>,
        directory_filter: Option<String>,
    ) -> AppState {
        test_state_and_index(sessions, directory_filter).0
    }

    fn test_state_and_index(
        sessions: Vec<Session>,
        directory_filter: Option<String>,
    ) -> (AppState, SessionIndex) {
        let temp = tempdir().unwrap();
        let path = temp.keep();
        let index = SessionIndex::open(path.join("index")).unwrap();
        index.rebuild(sessions).unwrap();
        let state = AppState::new(
            String::new(),
            None,
            directory_filter,
            false,
            SearchEngine::from_index(index.clone()),
            None,
            Theme::dark(),
        );
        (state, index)
    }

    fn type_query(state: &mut AppState, query: &str) {
        for ch in query.chars() {
            handle_key(state, key(KeyCode::Char(ch), KeyModifiers::NONE)).unwrap();
        }
    }

    #[test]
    fn plain_j_and_k_type_into_search() {
        let mut state = test_state(Vec::new());

        handle_key(&mut state, key(KeyCode::Char('j'), KeyModifiers::NONE)).unwrap();
        handle_key(&mut state, key(KeyCode::Char('k'), KeyModifiers::NONE)).unwrap();

        assert_eq!(state.query, "jk");
        assert_eq!(state.cursor, 2);
    }

    #[test]
    fn plus_and_minus_type_into_search() {
        let mut state = test_state(Vec::new());

        handle_key(&mut state, key(KeyCode::Char('-'), KeyModifiers::NONE)).unwrap();
        handle_key(&mut state, key(KeyCode::Char('+'), KeyModifiers::SHIFT)).unwrap();

        assert_eq!(state.query, "-+");
        assert_eq!(state.cursor, 2);
    }

    #[test]
    fn ctrl_j_and_ctrl_k_keep_navigation_shortcuts() {
        let mut state = test_state(vec![session("a"), session("b")]);

        handle_key(&mut state, key(KeyCode::Char('j'), KeyModifiers::CONTROL)).unwrap();
        assert_eq!(state.selected, 1);
        assert!(state.query.is_empty());

        handle_key(&mut state, key(KeyCode::Char('k'), KeyModifiers::CONTROL)).unwrap();
        assert_eq!(state.selected, 0);
        assert!(state.query.is_empty());
    }

    #[test]
    fn f1_opens_help_and_suspends_search_input() {
        let mut state = test_state(Vec::new());

        handle_key(&mut state, key(KeyCode::F(1), KeyModifiers::NONE)).unwrap();
        assert!(state.show_help);

        handle_key(&mut state, key(KeyCode::Char('z'), KeyModifiers::NONE)).unwrap();
        assert!(state.query.is_empty());

        handle_key(&mut state, key(KeyCode::F(1), KeyModifiers::NONE)).unwrap();
        assert!(!state.show_help);
    }

    #[test]
    fn emacs_keys_move_the_search_cursor() {
        let mut state = test_state(Vec::new());
        type_query(&mut state, "alpha βeta");
        let end = state.query.chars().count();

        handle_key(&mut state, key(KeyCode::Char('a'), KeyModifiers::CONTROL)).unwrap();
        assert_eq!(state.cursor, 0);

        handle_key(&mut state, key(KeyCode::Char('f'), KeyModifiers::CONTROL)).unwrap();
        assert_eq!(state.cursor, 1);

        handle_key(&mut state, key(KeyCode::Char('b'), KeyModifiers::CONTROL)).unwrap();
        assert_eq!(state.cursor, 0);

        handle_key(&mut state, key(KeyCode::Char('e'), KeyModifiers::CONTROL)).unwrap();
        assert_eq!(state.cursor, end);
    }

    #[test]
    fn emacs_keys_delete_search_text() {
        let mut state = test_state(Vec::new());
        type_query(&mut state, "aβc");
        state.cursor = 1;

        handle_key(&mut state, key(KeyCode::Char('d'), KeyModifiers::CONTROL)).unwrap();
        assert_eq!(state.query, "ac");
        assert_eq!(state.cursor, 1);

        state.cursor = state.query.chars().count();
        type_query(&mut state, " beta  ");
        handle_key(&mut state, key(KeyCode::Char('w'), KeyModifiers::CONTROL)).unwrap();
        assert_eq!(state.query, "ac ");

        handle_key(&mut state, key(KeyCode::Char('u'), KeyModifiers::CONTROL)).unwrap();
        assert!(state.query.is_empty());
        assert_eq!(state.cursor, 0);
    }

    #[test]
    fn alt_plus_and_minus_scroll_preview() {
        let mut state = test_state(Vec::new());
        state.preview_scroll = 3;
        state.preview_scroll_target = 3;

        handle_key(
            &mut state,
            key(KeyCode::Char('+'), KeyModifiers::ALT | KeyModifiers::SHIFT),
        )
        .unwrap();
        assert_eq!(state.preview_scroll_target, 0);

        handle_key(&mut state, key(KeyCode::Char('-'), KeyModifiers::ALT)).unwrap();
        assert_eq!(state.preview_scroll_target, 3);
        assert!(state.query.is_empty());
    }

    #[test]
    fn tab_accepts_agent_suggestion_before_cycling_filter() {
        let mut state = test_state(Vec::new());

        type_query(&mut state, "agent:c");
        assert_eq!(state.suggestion_suffix().as_deref(), Some("laude"));

        handle_key(&mut state, key(KeyCode::Tab, KeyModifiers::NONE)).unwrap();

        assert_eq!(state.query, "agent:claude");
        assert_eq!(state.cursor, "agent:claude".chars().count());
        assert_eq!(state.active_agent_filter().as_deref(), Some("claude"));
    }

    #[test]
    fn tab_accepts_date_suggestion() {
        let mut state = test_state(Vec::new());

        type_query(&mut state, "date:y");

        assert_eq!(state.suggestion_suffix().as_deref(), Some("esterday"));
        handle_key(&mut state, key(KeyCode::Tab, KeyModifiers::NONE)).unwrap();

        assert_eq!(state.query, "date:yesterday");
    }

    #[test]
    fn filter_tabs_and_cycle_include_only_agents_with_sessions() {
        let mut state = test_state(vec![
            session_for_agent("codex-1", "codex", "/tmp/codex"),
            session_for_agent("claude-1", "claude", "/tmp/claude"),
            session_for_agent("codex-2", "codex", "/tmp/codex"),
        ]);

        assert_eq!(
            state.agent_filters_with_sessions(),
            vec![("claude", 1), ("codex", 2)]
        );

        handle_key(&mut state, key(KeyCode::Tab, KeyModifiers::NONE)).unwrap();

        assert_eq!(state.query, "agent:claude");
        assert_eq!(state.active_agent_filter().as_deref(), Some("claude"));
        let request = state.take_search_request().unwrap();
        assert_eq!(request.query, "agent:claude");
        assert_eq!(request.agent_filter, None);
        assert_eq!(request.directory_filter, None);
    }

    #[test]
    fn filter_cycle_stays_on_all_when_no_agent_has_sessions() {
        let mut state = test_state(Vec::new());

        handle_key(&mut state, key(KeyCode::Tab, KeyModifiers::NONE)).unwrap();

        assert!(state.agent_filters_with_sessions().is_empty());
        assert!(state.query.is_empty());
        assert!(state.all_agent_filter_active());
    }

    #[test]
    fn deleting_cycled_filter_keyword_clears_filter() {
        let mut state = test_state(vec![session("codex-1")]);

        handle_key(&mut state, key(KeyCode::Tab, KeyModifiers::NONE)).unwrap();
        let query_len = state.query.chars().count();
        for _ in 0..query_len {
            handle_key(&mut state, key(KeyCode::Backspace, KeyModifiers::NONE)).unwrap();
        }

        assert!(state.query.is_empty());
        assert_eq!(state.active_agent_filter(), None);
        let request = state.take_search_request().unwrap();
        assert_eq!(request.agent_filter, None);
        assert_eq!(request.directory_filter, None);
    }

    #[test]
    fn reverse_filter_cycle_removes_agent_keyword_for_all() {
        let mut state = test_state(Vec::new());

        type_query(&mut state, "api agent:antigravity");
        handle_key(&mut state, key(KeyCode::BackTab, KeyModifiers::SHIFT)).unwrap();

        assert_eq!(state.query, "api");
        assert_eq!(state.active_agent_filter(), None);
    }

    #[test]
    fn typed_agent_keyword_syncs_filter_without_overriding_query_filter() {
        let mut state = test_state(Vec::new());

        type_query(&mut state, "agent:claude,codex");

        assert_eq!(state.active_agent_filter(), None);
        assert_eq!(
            state.active_agent_filters(),
            vec!["claude".to_string(), "codex".to_string()]
        );
        assert!(!state.all_agent_filter_active());
        let request = state.take_search_request().unwrap();
        assert_eq!(request.query, "agent:claude,codex");
        assert_eq!(request.agent_filter, None);
        assert_eq!(request.directory_filter, None);
    }

    #[test]
    fn negated_agent_keyword_does_not_activate_all_filter() {
        let mut state = test_state(Vec::new());

        type_query(&mut state, "-agent:claude");

        assert!(state.active_agent_filters().is_empty());
        assert!(!state.all_agent_filter_active());
        let request = state.take_search_request().unwrap();
        assert_eq!(request.query, "-agent:claude");
        assert_eq!(request.agent_filter, None);
        assert_eq!(request.directory_filter, None);
    }

    #[test]
    fn cli_directory_filter_limits_tui_search_until_query_overrides_it() {
        let mut state = test_state_with_directory_filter(
            vec![
                session_in("backend", "/work/backend"),
                session_in("frontend", "/work/frontend"),
            ],
            Some("backend".to_string()),
        );

        assert_eq!(state.visible.len(), 1);
        assert_eq!(state.visible[0].id, "backend");

        handle_key(&mut state, key(KeyCode::Char('a'), KeyModifiers::NONE)).unwrap();
        let request = state.take_search_request().unwrap();
        assert_eq!(request.directory_filter.as_deref(), Some("backend"));

        state.query = "dir:frontend".to_string();
        state.cursor = state.query.chars().count();
        state.refresh_search();

        assert_eq!(state.visible.len(), 1);
        assert_eq!(state.visible[0].id, "frontend");
    }

    #[test]
    fn mouse_wheel_over_results_moves_selection() {
        let mut state = test_state((0..10).map(|idx| session(&idx.to_string())).collect());

        assert!(send_mouse(
            &mut state,
            mouse(MouseEventKind::ScrollDown, 10, 6),
            Rect::new(0, 0, 120, 40),
        ));

        assert_eq!(state.selected, 3);
        assert_eq!(state.preview_scroll, 0);
    }

    #[test]
    fn mouse_wheel_over_preview_scrolls_preview() {
        let mut state = test_state(vec![session("a")]);

        assert!(send_mouse(
            &mut state,
            mouse(MouseEventKind::ScrollDown, 100, 6),
            Rect::new(0, 0, 120, 40),
        ));

        assert_eq!(state.selected, 0);
        assert_eq!(state.preview_scroll_target, 3);
    }

    type TestTerminal = ratatui::Terminal<ratatui::backend::TestBackend>;

    fn long_session(messages: usize) -> Session {
        let mut long = session("long");
        long.content = (1..=messages)
            .map(|n| format!("» line {n}"))
            .collect::<Vec<_>>()
            .join("\n\n");
        long
    }

    fn drawn(state: &AppState) -> TestTerminal {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 30)).unwrap();
        terminal.draw(|frame| super::draw(frame, state)).unwrap();
        terminal
    }

    fn screen(terminal: &TestTerminal) -> String {
        let buffer = terminal.backend().buffer();
        buffer
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>()
    }

    /// Runs animation frames until the preview reaches its scroll target.
    fn settle_preview_scroll(state: &mut AppState) -> usize {
        let mut frames = 0;
        while state.preview_scrolling() {
            state.step_preview_scroll();
            frames += 1;
            assert!(frames < 100, "preview scroll never settled");
        }
        frames
    }

    /// Rows of the screen's last column that show the preview's scroll thumb.
    fn scroll_thumb_rows(terminal: &TestTerminal) -> Vec<u16> {
        let buffer = terminal.backend().buffer();
        let x = buffer.area.right() - 1;
        (0..buffer.area.height)
            .filter(|&y| buffer[(x, y)].symbol() == "┃")
            .collect()
    }

    /// The first and last text rows beside the preview's right border.
    fn preview_text_rows(terminal: &TestTerminal) -> (u16, u16) {
        let buffer = terminal.backend().buffer();
        let x = buffer.area.right() - 1;
        let row_of = |symbol: &str| {
            (0..buffer.area.height)
                .rev()
                .find(|&y| buffer[(x, y)].symbol() == symbol)
                .unwrap()
        };
        (row_of("╮") + 1, row_of("╯") - 1)
    }

    #[test]
    fn preview_scroll_stops_at_the_last_line() {
        let mut state = test_state(vec![long_session(40)]);
        let mut terminal = drawn(&state);

        for _ in 0..100 {
            state.scroll_preview(3);
        }
        settle_preview_scroll(&mut state);
        terminal.draw(|frame| super::draw(frame, &state)).unwrap();
        assert!(screen(&terminal).contains("line 40"));

        let bottom = state.preview_scroll;
        state.scroll_preview(-3);
        assert_eq!(state.preview_scroll_target, bottom - 3);
    }

    #[test]
    fn preview_scroll_glides_to_its_target() {
        let mut state = test_state(vec![long_session(40)]);
        drawn(&state);

        state.scroll_preview(12);
        assert_eq!(state.preview_scroll, 0, "scrolling waits for a frame");
        state.step_preview_scroll();
        let first = state.preview_scroll;
        assert!(0 < first && first < 12, "first frame moved to {first}");
        let frames = 1 + settle_preview_scroll(&mut state);
        assert_eq!(state.preview_scroll, 12);
        assert!(frames <= 10, "glide took {frames} frames");

        state.scroll_preview(-12);
        settle_preview_scroll(&mut state);
        assert_eq!(state.preview_scroll, 0);
    }

    #[test]
    fn selecting_another_session_shows_its_top_at_once() {
        let mut state = test_state(vec![long_session(40), long_session(40)]);
        drawn(&state);
        state.scroll_preview(12);
        state.step_preview_scroll();

        state.move_selection(1);

        assert_eq!(state.preview_scroll, 0);
        assert!(!state.preview_scrolling());
    }

    #[test]
    fn preview_scrollbar_follows_the_offset() {
        let mut state = test_state(vec![long_session(40)]);
        let mut terminal = drawn(&state);
        let (first_row, last_row) = preview_text_rows(&terminal);

        let top = scroll_thumb_rows(&terminal);
        assert_eq!(top.first(), Some(&first_row));
        assert!(top.last() < Some(&last_row));

        state.scroll_preview(isize::MAX);
        settle_preview_scroll(&mut state);
        terminal.draw(|frame| super::draw(frame, &state)).unwrap();
        let bottom = scroll_thumb_rows(&terminal);
        assert_eq!(bottom.last(), Some(&last_row));
        assert!(bottom.first() > Some(&first_row));
    }

    #[test]
    fn preview_scrollbar_is_hidden_when_the_text_fits() {
        let state = test_state(vec![long_session(2)]);

        assert!(scroll_thumb_rows(&drawn(&state)).is_empty());
    }

    fn many_sessions(count: usize) -> Vec<Session> {
        (0..count).map(|n| session(&n.to_string())).collect()
    }

    /// The Sessions pane's rows: its right border column, and the text of
    /// each result row from top to bottom.
    fn results_pane(terminal: &TestTerminal) -> (u16, Vec<String>) {
        let buffer = terminal.backend().buffer();
        let row_text = |y: u16| {
            (0..buffer.area.width)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
        };
        let title_row = (0..buffer.area.height)
            .find(|&y| row_text(y).contains(" Sessions "))
            .unwrap();
        let border_x = (0..buffer.area.width)
            .find(|&x| buffer[(x, title_row)].symbol() == "╮")
            .unwrap();
        let rows = (title_row + 2..buffer.area.height)
            .map(|y| {
                (1..border_x)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
            })
            .take_while(|row| row.contains("Session "))
            .collect();
        (border_x, rows)
    }

    #[test]
    fn moving_up_moves_the_highlight_before_the_list() {
        let mut state = test_state(many_sessions(50));
        let mut terminal = drawn(&state);
        state.move_selection(30);
        terminal.draw(|frame| super::draw(frame, &state)).unwrap();
        let (_, before) = results_pane(&terminal);
        assert!(before.last().unwrap().starts_with('▸'));

        state.move_selection(-1);
        terminal.draw(|frame| super::draw(frame, &state)).unwrap();
        let (_, after) = results_pane(&terminal);

        let titles = |rows: &[String]| {
            rows.iter()
                .map(|row| row.trim_start_matches(['▸', ' ']).to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(titles(&after), titles(&before), "the list scrolled");
        assert!(after[after.len() - 2].starts_with('▸'));
    }

    #[test]
    fn results_scrollbar_follows_the_list() {
        let mut state = test_state(many_sessions(50));
        let mut terminal = drawn(&state);
        let (border_x, rows) = results_pane(&terminal);
        let thumb_rows = |terminal: &TestTerminal| {
            let buffer = terminal.backend().buffer();
            (0..buffer.area.height)
                .filter(|&y| buffer[(border_x, y)].symbol() == "┃")
                .collect::<Vec<_>>()
        };
        let top = thumb_rows(&terminal);
        let first_row = top[0];

        state.move_selection(49);
        terminal.draw(|frame| super::draw(frame, &state)).unwrap();
        let bottom = thumb_rows(&terminal);

        assert_eq!(*bottom.last().unwrap(), first_row + rows.len() as u16 - 1);
        assert!(bottom[0] > first_row);
    }

    #[test]
    fn results_scrollbar_is_hidden_when_the_list_fits() {
        let state = test_state(many_sessions(3));
        let terminal = drawn(&state);
        let (border_x, _) = results_pane(&terminal);
        let buffer = terminal.backend().buffer();

        assert!((0..buffer.area.height).all(|y| buffer[(border_x, y)].symbol() != "┃"));
    }

    #[test]
    fn mouse_wheel_outside_main_area_is_ignored() {
        let mut state = test_state(vec![session("a")]);

        assert!(!send_mouse(
            &mut state,
            mouse(MouseEventKind::ScrollDown, 10, 1),
            Rect::new(0, 0, 120, 40),
        ));

        assert_eq!(state.selected, 0);
        assert_eq!(state.preview_scroll, 0);
    }

    #[test]
    fn mouse_wheel_is_ignored_while_modal_is_open() {
        let mut state = test_state((0..10).map(|idx| session(&idx.to_string())).collect());
        handle_key(&mut state, key(KeyCode::Enter, KeyModifiers::NONE)).unwrap();
        assert!(state.modal.is_some());

        assert!(!send_mouse(
            &mut state,
            mouse(MouseEventKind::ScrollDown, 10, 6),
            Rect::new(0, 0, 120, 40),
        ));

        assert_eq!(state.selected, 0);
        assert_eq!(state.preview_scroll, 0);
    }

    #[test]
    fn typing_requests_search_without_blocking_visible_results() {
        let mut state = test_state(vec![session("a")]);

        handle_key(&mut state, key(KeyCode::Char('z'), KeyModifiers::NONE)).unwrap();

        assert_eq!(state.query, "z");
        assert_eq!(state.visible.len(), 1);
        let request = state.take_search_request().unwrap();
        assert_eq!(request.query, "z");
        assert_eq!(request.agent_filter, None);
        assert_eq!(request.directory_filter, None);
        assert!(state.take_search_request().is_none());
    }

    #[test]
    fn stale_search_results_are_ignored() {
        let mut state = test_state(vec![session("a")]);

        handle_key(&mut state, key(KeyCode::Char('a'), KeyModifiers::NONE)).unwrap();
        let stale = state.take_search_request().unwrap();
        handle_key(&mut state, key(KeyCode::Char('b'), KeyModifiers::NONE)).unwrap();
        let latest = state.take_search_request().unwrap();

        assert!(!state.apply_search_result(stale.generation, Vec::new(), 10.0, None));
        assert_eq!(state.visible.len(), 1);
        assert!(state.apply_search_result(latest.generation, Vec::new(), 1.0, None));
        assert!(state.visible.is_empty());
    }

    #[test]
    fn new_search_results_reset_selection_to_top() {
        let mut state = test_state(vec![session("a"), session("b"), session("c")]);
        state.move_selection(2);
        assert_eq!(state.selected, 2);

        handle_key(&mut state, key(KeyCode::Char('z'), KeyModifiers::NONE)).unwrap();
        let request = state.take_search_request().unwrap();
        assert!(state.apply_search_result(
            request.generation,
            vec![session("b"), session("c")],
            1.0,
            None
        ));

        assert_eq!(state.selected, 0);
        assert_eq!(state.selected_session().unwrap().id, "b");
    }

    #[test]
    fn background_refresh_preserves_selected_session_identity() {
        let base = Local::now();
        let mut first = session("a");
        first.timestamp = base + ChronoDuration::seconds(2);
        let mut selected = session("b");
        selected.timestamp = base + ChronoDuration::seconds(1);
        let mut last = session("c");
        last.timestamp = base;
        let (mut state, index) =
            test_state_and_index(vec![first.clone(), selected.clone(), last.clone()], None);
        state.selected = 1;
        assert_eq!(state.selected_session().unwrap().id, "b");

        let mut newer = session("newer");
        newer.timestamp = base + ChronoDuration::seconds(3);
        index
            .rebuild(vec![newer, first, selected.clone(), last])
            .unwrap();

        super::state::handle_scan_message(
            &mut state,
            super::state::ScanMessage::Progress {
                elapsed: Duration::ZERO,
                new_or_modified: 1,
                deleted: 0,
                total: 4,
            },
        );

        assert_eq!(state.selected, 1);
        assert_eq!(state.selected_session().unwrap().id, "b");
        let request = state.take_search_request().unwrap();
        assert!(request.reload_index);
        assert_eq!(
            request.preserve_selection.as_ref(),
            Some(&(selected.agent.clone(), selected.id.clone()))
        );
        state.engine.reload().unwrap();
        let visible = state.engine.search(
            &request.query,
            request.agent_filter.as_deref(),
            request.directory_filter.as_deref(),
            100,
        );
        assert!(state.apply_search_result(
            request.generation,
            visible,
            0.0,
            request.preserve_selection.as_ref()
        ));
        assert_eq!(state.selected, 2);
        assert_eq!(state.selected_session().unwrap().id, "b");
    }

    #[test]
    fn repeated_refresh_messages_preserve_selected_session_identity() {
        let base = Local::now();
        let mut first = session("a");
        first.timestamp = base + ChronoDuration::seconds(2);
        let mut selected = session("b");
        selected.timestamp = base + ChronoDuration::seconds(1);
        let mut last = session("c");
        last.timestamp = base;
        let (mut state, index) =
            test_state_and_index(vec![first.clone(), selected.clone(), last.clone()], None);
        state.selected = 1;

        let mut newer = session("newer");
        newer.timestamp = base + ChronoDuration::seconds(3);
        index
            .rebuild(vec![newer, first, selected.clone(), last])
            .unwrap();

        super::state::handle_scan_message(
            &mut state,
            super::state::ScanMessage::Progress {
                elapsed: Duration::ZERO,
                new_or_modified: 1,
                deleted: 0,
                total: 4,
            },
        );
        let first_request = state.take_search_request().unwrap();
        assert_eq!(
            first_request.preserve_selection.as_ref(),
            Some(&(selected.agent.clone(), selected.id.clone()))
        );

        super::state::handle_scan_message(
            &mut state,
            super::state::ScanMessage::Finished {
                elapsed: Duration::ZERO,
                new_or_modified: 1,
                deleted: 0,
                total: 4,
            },
        );
        let second_request = state.take_search_request().unwrap();
        assert_eq!(
            second_request.preserve_selection.as_ref(),
            Some(&(selected.agent.clone(), selected.id.clone()))
        );

        let visible = state.engine.search(
            &second_request.query,
            second_request.agent_filter.as_deref(),
            second_request.directory_filter.as_deref(),
            100,
        );
        assert!(state.apply_search_result(
            second_request.generation,
            visible,
            0.0,
            second_request.preserve_selection.as_ref()
        ));
        assert_eq!(state.selected_session().unwrap().id, "b");
    }

    #[test]
    fn background_refresh_does_not_undo_newer_navigation() {
        let base = Local::now();
        let mut first = session("a");
        first.timestamp = base + ChronoDuration::seconds(2);
        let mut initially_selected = session("b");
        initially_selected.timestamp = base + ChronoDuration::seconds(1);
        let mut newly_selected = session("c");
        newly_selected.timestamp = base;
        let (mut state, index) = test_state_and_index(
            vec![
                first.clone(),
                initially_selected.clone(),
                newly_selected.clone(),
            ],
            None,
        );
        state.selected = 1;

        let mut newer = session("newer");
        newer.timestamp = base + ChronoDuration::seconds(3);
        index
            .rebuild(vec![newer, first, initially_selected, newly_selected])
            .unwrap();
        super::state::handle_scan_message(
            &mut state,
            super::state::ScanMessage::Progress {
                elapsed: Duration::ZERO,
                new_or_modified: 1,
                deleted: 0,
                total: 4,
            },
        );
        let request = state.take_search_request().unwrap();

        state.move_selection(1);
        assert_eq!(state.selected_session().unwrap().id, "c");
        state.engine.reload().unwrap();
        let visible = state.engine.search(
            &request.query,
            request.agent_filter.as_deref(),
            request.directory_filter.as_deref(),
            100,
        );
        assert!(state.apply_search_result(
            request.generation,
            visible,
            0.0,
            request.preserve_selection.as_ref()
        ));

        assert_eq!(state.selected_session().unwrap().id, "c");
    }

    #[test]
    fn background_refresh_does_not_preserve_selection_over_typed_search() {
        let base = Local::now();
        let mut first = session("a");
        first.timestamp = base + ChronoDuration::seconds(2);
        let mut second = session("c");
        second.timestamp = base + ChronoDuration::seconds(1);
        let mut stale_selection = session("stale");
        stale_selection.timestamp = base;
        let mut state = test_state(vec![first, second, stale_selection]);
        state.move_selection(2);
        assert_eq!(state.selected_session().unwrap().id, "stale");

        handle_key(&mut state, key(KeyCode::Char('b'), KeyModifiers::NONE)).unwrap();
        let typed_request = state.take_search_request().unwrap();
        assert!(typed_request.preserve_selection.is_none());

        super::state::handle_scan_message(
            &mut state,
            super::state::ScanMessage::Progress {
                elapsed: Duration::ZERO,
                new_or_modified: 1,
                deleted: 0,
                total: 3,
            },
        );

        let refresh_request = state.take_search_request().unwrap();
        assert!(refresh_request.reload_index);
        assert!(refresh_request.preserve_selection.is_none());
        assert!(state.apply_search_result(
            refresh_request.generation,
            vec![session("b"), session("c")],
            0.0,
            refresh_request.preserve_selection.as_ref()
        ));
        assert_eq!(state.selected, 0);
        assert_eq!(state.selected_session().unwrap().id, "b");
    }

    #[test]
    fn action_notices_clear_after_their_duration() {
        let mut state = test_state(vec![session_for_agent(
            "a",
            "unknown-agent",
            "/tmp/fast-resume",
        )]);

        handle_key(&mut state, key(KeyCode::Enter, KeyModifiers::NONE)).unwrap();
        assert_eq!(
            state.status,
            "No resume command available for selected session"
        );
        assert!(!state.expire_status(Instant::now()));

        assert!(state.expire_status(Instant::now() + NOTICE_DURATION));
        assert!(state.status.is_empty());
    }

    #[test]
    fn notice_timeout_keeps_a_later_pending_search_status() {
        let mut state = test_state(vec![session("a")]);
        state.show_notice("copied: codex resume abc");

        handle_key(&mut state, key(KeyCode::Char('z'), KeyModifiers::NONE)).unwrap();
        state.take_search_request().unwrap();
        handle_key(&mut state, key(KeyCode::Enter, KeyModifiers::NONE)).unwrap();

        assert!(!state.expire_status(Instant::now() + NOTICE_DURATION));
        assert_eq!(state.status, PENDING_SEARCH_STATUS);
    }

    #[test]
    fn refresh_messages_do_not_overwrite_footer_status() {
        let mut state = test_state(vec![session("a")]);
        state.status = "copied: codex resume abc".to_string();

        super::state::handle_scan_message(
            &mut state,
            super::state::ScanMessage::Finished {
                elapsed: Duration::from_millis(17_784),
                new_or_modified: 1_964,
                deleted: 0,
                total: 1_964,
            },
        );

        assert_eq!(state.status, "copied: codex resume abc");
        assert_eq!(
            state.refresh_status,
            "refreshed: 1964 sessions, 1964 changed, 17.8s"
        );
    }

    #[test]
    fn failed_refresh_reports_error_without_requesting_a_search() {
        let mut state = test_state(vec![session("a")]);

        super::state::handle_scan_message(
            &mut state,
            super::state::ScanMessage::Failed {
                elapsed: Duration::from_millis(250),
                error: "index writer is locked".to_string(),
            },
        );

        assert!(!state.scanning);
        assert_eq!(
            state.refresh_status,
            "refresh failed after 250ms: index writer is locked"
        );
        assert!(state.take_search_request().is_none());
        assert_eq!(state.selected_session().unwrap().id, "a");
    }

    #[test]
    fn search_errors_keep_visible_results_and_finish_the_generation() {
        let mut state = test_state(vec![session("a")]);
        handle_key(&mut state, key(KeyCode::Char('z'), KeyModifiers::NONE)).unwrap();
        let request = state.take_search_request().unwrap();

        assert!(state.apply_search_error(request.generation, "reload failed"));

        assert_eq!(state.selected_session().unwrap().id, "a");
        assert_eq!(state.status, "search failed: reload failed");
        assert!(!state.search_pending());
    }

    #[test]
    fn actions_wait_for_pending_search_results_before_using_selection() {
        let mut state = test_state(vec![session("a")]);

        handle_key(&mut state, key(KeyCode::Char('z'), KeyModifiers::NONE)).unwrap();
        let stale = state.take_search_request().unwrap();
        let exit = handle_key(&mut state, key(KeyCode::Enter, KeyModifiers::NONE)).unwrap();

        assert!(exit.is_none());
        assert_eq!(state.visible.len(), 1);
        assert!(state.modal.is_none());
        assert!(state.status.contains("searching"));
        assert!(state.apply_search_result(stale.generation, Vec::new(), 10.0, None));
        assert!(state.visible.is_empty());
        assert!(state.status.is_empty());
    }

    #[test]
    fn actions_do_not_use_matching_results_before_redraw() {
        let mut state = test_state(vec![session("a"), session("b")]);
        state.selected = state
            .visible
            .iter()
            .position(|session| session.id == "a")
            .unwrap();
        assert_eq!(state.selected_session().unwrap().id, "a");

        handle_key(&mut state, key(KeyCode::Char('b'), KeyModifiers::NONE)).unwrap();
        let request = state.take_search_request().unwrap();
        let exit = handle_key(&mut state, key(KeyCode::Enter, KeyModifiers::NONE)).unwrap();

        assert!(exit.is_none());
        assert!(state.modal.is_none());
        assert_eq!(state.selected_session().unwrap().id, "a");
        assert!(state.status.contains("searching"));

        assert!(state.apply_search_result(request.generation, vec![session("b")], 10.0, None));
        assert_eq!(state.selected_session().unwrap().id, "b");
        assert!(state.status.is_empty());
    }

    #[test]
    fn yolo_modal_confirms_original_session_after_selection_changes() {
        let mut state = test_state(vec![session("a"), session("b")]);
        let original_id = state.selected_session().unwrap().id.clone();

        let exit = handle_key(&mut state, key(KeyCode::Enter, KeyModifiers::NONE)).unwrap();
        assert!(exit.is_none());
        assert_eq!(state.modal.as_ref().unwrap().session.id, original_id);

        state.selected = if state.selected == 0 { 1 } else { 0 };
        let exit = handle_key(&mut state, key(KeyCode::Char('y'), KeyModifiers::NONE))
            .unwrap()
            .unwrap();

        match exit {
            super::TuiExit::Resume { command, directory } => {
                assert_eq!(
                    command.last().map(String::as_str),
                    Some(original_id.as_str())
                );
                assert_eq!(directory, "/tmp/fast-resume");
            }
            super::TuiExit::Quit => panic!("expected resume exit"),
        }
    }

    #[test]
    fn yolo_modal_arrows_select_buttons_directionally() {
        let mut state = test_state(vec![session("a")]);

        handle_key(&mut state, key(KeyCode::Enter, KeyModifiers::NONE)).unwrap();
        assert!(!state.modal.as_ref().unwrap().selected);

        handle_key(&mut state, key(KeyCode::Left, KeyModifiers::NONE)).unwrap();
        assert!(!state.modal.as_ref().unwrap().selected);

        handle_key(&mut state, key(KeyCode::Right, KeyModifiers::NONE)).unwrap();
        assert!(state.modal.as_ref().unwrap().selected);

        handle_key(&mut state, key(KeyCode::Left, KeyModifiers::NONE)).unwrap();
        assert!(!state.modal.as_ref().unwrap().selected);

        handle_key(&mut state, key(KeyCode::Tab, KeyModifiers::NONE)).unwrap();
        assert!(state.modal.as_ref().unwrap().selected);
    }

    #[test]
    fn ctrl_y_does_not_confirm_yolo_modal() {
        let mut state = test_state(vec![session("a")]);

        handle_key(&mut state, key(KeyCode::Enter, KeyModifiers::NONE)).unwrap();
        assert!(state.modal.is_some());

        let exit = handle_key(&mut state, key(KeyCode::Char('y'), KeyModifiers::CONTROL)).unwrap();

        assert!(exit.is_none());
        assert!(state.modal.is_some());
        assert!(!state.modal.as_ref().unwrap().selected);
    }

    #[test]
    fn enter_resumes_crush_sessions() {
        let mut crush = session("crush-1");
        crush.agent = "crush".to_string();
        let mut state = test_state(vec![crush]);
        state.yolo = true;

        let exit = handle_key(&mut state, key(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap()
            .unwrap();

        match exit {
            super::TuiExit::Resume { command, directory } => {
                assert_eq!(command, vec!["crush", "--yolo", "--session", "crush-1"]);
                assert_eq!(directory, "/tmp/fast-resume");
            }
            super::TuiExit::Quit => panic!("expected resume exit"),
        }
    }

    #[test]
    fn enter_resumes_vibe_session_without_yolo_modal() {
        let vibe = session_for_agent("vibe-1", "vibe", "/tmp/fast-resume");
        let mut state = test_state(vec![vibe]);

        let exit = handle_key(&mut state, key(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap()
            .unwrap();

        assert!(state.modal.is_none());
        match exit {
            super::TuiExit::Resume { command, directory } => {
                assert_eq!(command, vec!["vibe", "--resume", "vibe-1"]);
                assert_eq!(directory, "/tmp/fast-resume");
            }
            super::TuiExit::Quit => panic!("expected resume exit"),
        }
    }

    #[test]
    fn enter_resumes_yolo_vibe_session_with_auto_approve() {
        let mut vibe = session_for_agent("vibe-1", "vibe", "/tmp/fast-resume");
        vibe.yolo = true;
        let mut state = test_state(vec![vibe]);

        let exit = handle_key(&mut state, key(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap()
            .unwrap();

        assert!(state.modal.is_none());
        match exit {
            super::TuiExit::Resume { command, .. } => {
                assert_eq!(
                    command,
                    vec!["vibe", "--agent", "auto-approve", "--resume", "vibe-1"]
                );
            }
            super::TuiExit::Quit => panic!("expected resume exit"),
        }
    }

    #[test]
    fn global_yolo_still_adds_auto_approve_for_vibe_sessions() {
        let vibe = session_for_agent("vibe-1", "vibe", "/tmp/fast-resume");
        let mut state = test_state(vec![vibe]);
        state.yolo = true;

        let exit = handle_key(&mut state, key(KeyCode::Enter, KeyModifiers::NONE))
            .unwrap()
            .unwrap();

        assert!(state.modal.is_none());
        match exit {
            super::TuiExit::Resume { command, .. } => {
                assert_eq!(
                    command,
                    vec!["vibe", "--agent", "auto-approve", "--resume", "vibe-1"]
                );
            }
            super::TuiExit::Quit => panic!("expected resume exit"),
        }
    }
    /// The screen cell where `text` first appears on row `y`.
    fn position_in_row(terminal: &TestTerminal, y: u16, text: &str) -> (u16, u16) {
        let buffer = terminal.backend().buffer();
        let cells: Vec<&str> = (0..buffer.area.width)
            .map(|x| buffer[(x, y)].symbol())
            .collect();
        let x = (0..cells.len())
            .find(|&x| cells[x..].concat().starts_with(text))
            .unwrap_or_else(|| panic!("{text:?} is not on row {y}"));
        (x as u16, y)
    }

    /// The screen cell where `text` first appears.
    fn position_of(terminal: &TestTerminal, text: &str) -> (u16, u16) {
        let buffer = terminal.backend().buffer();
        let y = (0..buffer.area.height)
            .find(|&y| {
                (0..buffer.area.width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
                    .contains(text)
            })
            .unwrap_or_else(|| panic!("{text:?} is not on screen"));
        position_in_row(terminal, y, text)
    }

    fn click(
        state: &mut AppState,
        (column, row): (u16, u16),
        now: Instant,
    ) -> Option<super::TuiExit> {
        let event = mouse(
            MouseEventKind::Down(crossterm::event::MouseButton::Left),
            column,
            row,
        );
        match super::handle_mouse(state, event, Rect::new(0, 0, 120, 30), now).unwrap() {
            super::MouseOutcome::Exit(exit) => Some(exit),
            _ => None,
        }
    }

    fn resume_command(exit: Option<super::TuiExit>) -> Vec<String> {
        match exit {
            Some(super::TuiExit::Resume { command, .. }) => command,
            _ => panic!("expected a resume exit"),
        }
    }

    /// Runs the pending search the way the search worker does and applies
    /// its result.
    fn finish_search(state: &mut AppState) {
        let request = state.take_search_request().expect("a search was requested");
        let result = super::run_search(&mut state.engine.clone(), request);
        assert!(state.apply_search_result(
            result.generation,
            result.visible.unwrap(),
            0.0,
            result.preserve_selection.as_ref()
        ));
    }

    #[test]
    fn selecting_near_the_end_loads_the_next_page() {
        let mut state = test_state(vibe_sessions(250));
        assert_eq!((state.visible.len(), state.match_count), (100, 250));
        assert!(screen(&drawn(&state)).contains("100 of 250 shown"));

        state.select(70);
        assert!(
            !state.load_more_if_needed(),
            "the selection is far from the end"
        );

        state.select(85);
        let selected = state.selected_session().unwrap().id.clone();
        state.preview_scroll_target = 4;
        assert!(state.load_more_if_needed());
        finish_search(&mut state);

        assert_eq!(state.visible.len(), 200);
        assert_eq!(state.selected_session().unwrap().id, selected);
        assert_eq!(state.preview_scroll_target, 4, "the preview kept its place");
        assert!(screen(&drawn(&state)).contains("200 of 250 shown"));

        state.select(199);
        assert!(state.load_more_if_needed());
        finish_search(&mut state);
        assert_eq!(state.visible.len(), 250);
        assert!(!state.load_more_if_needed(), "every match is loaded");
        assert!(screen(&drawn(&state)).contains(" 250 shown / 250 indexed"));
    }

    #[test]
    fn refreshes_keep_loaded_pages_and_new_searches_start_over() {
        let mut state = test_state(vibe_sessions(250));
        state.select(90);
        assert!(state.load_more_if_needed());
        finish_search(&mut state);
        assert_eq!(state.visible.len(), 200);

        state.request_search_preserving_selection(true);
        assert_eq!(state.take_search_request().unwrap().limit, 200);

        state.request_search();
        assert_eq!(state.take_search_request().unwrap().limit, 100);
    }

    #[test]
    fn a_pending_search_delays_loading_more() {
        let mut state = test_state(vibe_sessions(250));
        state.select(95);
        state.request_search_preserving_selection(true);
        assert!(!state.load_more_if_needed());
    }

    fn vibe_sessions(count: usize) -> Vec<Session> {
        (0..count)
            .map(|n| session_for_agent(&format!("vibe-{n}"), "vibe", "/tmp/fast-resume"))
            .collect()
    }

    #[test]
    fn clicking_a_result_selects_it() {
        let mut state = test_state(vibe_sessions(10));
        let terminal = drawn(&state);
        let title = state.visible[4].title.clone();

        let exit = click(&mut state, position_of(&terminal, &title), Instant::now());

        assert!(exit.is_none());
        assert_eq!(state.selected, 4);
    }

    #[test]
    fn double_clicking_a_result_resumes_it() {
        let mut state = test_state(vibe_sessions(10));
        let terminal = drawn(&state);
        let id = state.visible[4].id.clone();
        let row = position_of(&terminal, &state.visible[4].title);
        let start = Instant::now();

        assert!(click(&mut state, row, start).is_none());
        let exit = click(&mut state, row, start + Duration::from_millis(200));

        assert_eq!(resume_command(exit), vec!["vibe", "--resume", id.as_str()]);
    }

    #[test]
    fn slow_or_split_clicks_only_select() {
        let mut state = test_state(vibe_sessions(10));
        let terminal = drawn(&state);
        let first = position_of(&terminal, &state.visible[3].title);
        let second = position_of(&terminal, &state.visible[4].title);
        let start = Instant::now();

        click(&mut state, first, start);
        assert!(click(&mut state, first, start + Duration::from_millis(600)).is_none());
        assert!(click(&mut state, second, start + Duration::from_millis(700)).is_none());

        assert_eq!(state.selected, 4);
    }

    #[test]
    fn clicking_an_agent_tab_filters_by_that_agent() {
        let mut sessions = vibe_sessions(3);
        sessions.push(session_for_agent("claude-1", "claude", "/tmp/fast-resume"));
        let mut state = test_state(sessions);
        let mut terminal = drawn(&state);
        let tabs = super::layout::app(Rect::new(0, 0, 120, 30), true).filters.y;

        click(
            &mut state,
            position_in_row(&terminal, tabs, "claude"),
            Instant::now(),
        );
        assert_eq!(state.query, "agent:claude");
        assert!(state.take_search_request().is_some());

        terminal.draw(|frame| super::draw(frame, &state)).unwrap();
        click(
            &mut state,
            position_in_row(&terminal, tabs, "All"),
            Instant::now(),
        );
        assert_eq!(state.query, "");
    }

    #[test]
    fn clicks_wait_for_a_new_frame_after_the_layout_changes() {
        let mut sessions = vibe_sessions(3);
        sessions.push(session_for_agent("claude-1", "claude", "/tmp/fast-resume"));
        let mut state = test_state(sessions);
        let terminal = drawn(&state);
        let tabs = super::layout::app(Rect::new(0, 0, 120, 30), true).filters.y;
        let row = position_of(&terminal, &state.visible[2].title);

        click(
            &mut state,
            position_in_row(&terminal, tabs, "claude"),
            Instant::now(),
        );
        click(&mut state, row, Instant::now());

        assert_eq!(state.selected, 0, "a stale row was clicked");
    }

    #[test]
    fn clicking_yolo_modal_buttons_runs_the_matching_command() {
        for (button, yolo) in [("No (n)", false), ("Yolo (y)", true)] {
            let mut state = test_state(vec![session("a")]);
            handle_key(&mut state, key(KeyCode::Enter, KeyModifiers::NONE)).unwrap();
            let modal = state.modal.as_ref().unwrap();
            let expected = if yolo {
                modal.yolo_command.clone()
            } else {
                modal.normal_command.clone()
            };
            let terminal = drawn(&state);

            let exit = click(&mut state, position_of(&terminal, button), Instant::now());

            assert_eq!(resume_command(exit), expected, "{button}");
        }
    }

    #[test]
    fn clicking_outside_the_yolo_modal_closes_it() {
        let mut state = test_state(vec![session("a")]);
        handle_key(&mut state, key(KeyCode::Enter, KeyModifiers::NONE)).unwrap();
        let terminal = drawn(&state);

        click(
            &mut state,
            position_of(&terminal, "Resume session"),
            Instant::now(),
        );
        assert!(state.modal.is_some(), "a click inside closed the modal");

        drawn(&state);
        assert!(click(&mut state, (0, 0), Instant::now()).is_none());
        assert!(state.modal.is_none());
    }

    #[test]
    fn clicking_closes_help() {
        let mut state = test_state(vibe_sessions(3));
        state.show_help = true;
        let terminal = drawn(&state);

        click(
            &mut state,
            position_of(&terminal, "Keyboard shortcuts"),
            Instant::now(),
        );

        assert!(!state.show_help);
    }
    /// Moves the pointer and returns whether the screen needs a redraw.
    fn move_to(state: &mut AppState, (column, row): (u16, u16)) -> bool {
        send_mouse(
            state,
            mouse(MouseEventKind::Moved, column, row),
            Rect::new(0, 0, 120, 30),
        )
    }

    /// The OSC 22 pointer sequence written for the current hover, if any.
    fn pointer_output(state: &mut AppState) -> String {
        let mut out = Vec::new();
        super::mouse::sync_pointer(state, &mut out).unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn hovering_an_agent_tab_tints_it() {
        let mut sessions = vibe_sessions(3);
        sessions.push(session_for_agent("claude-1", "claude", "/tmp/fast-resume"));
        let mut state = test_state(sessions);
        let mut terminal = drawn(&state);
        let tabs = super::layout::app(Rect::new(0, 0, 120, 30), true).filters.y;
        let tab = position_in_row(&terminal, tabs, "claude");
        let tint = state.theme.filter_selected_bg;
        let tinted = |terminal: &TestTerminal| terminal.backend().buffer()[tab].bg == tint;
        assert!(!tinted(&terminal));

        assert!(move_to(&mut state, tab));
        terminal.draw(|frame| super::draw(frame, &state)).unwrap();
        assert!(tinted(&terminal));
        let bold = terminal.backend().buffer()[tab].modifier;
        assert!(
            !bold.contains(ratatui::style::Modifier::BOLD),
            "hover looks active"
        );

        assert!(move_to(&mut state, (0, 0)));
        terminal.draw(|frame| super::draw(frame, &state)).unwrap();
        assert!(!tinted(&terminal));
    }

    #[test]
    fn hovering_a_row_tints_it_but_keeps_the_selection_highlight() {
        let mut state = test_state(vibe_sessions(10));
        let mut terminal = drawn(&state);
        let tint = state.theme.filter_selected_bg;
        let other = position_of(&terminal, &state.visible[2].title);
        let selected = (other.0, other.1 - 2);
        let bg = |terminal: &TestTerminal, at: (u16, u16)| terminal.backend().buffer()[at].bg;
        assert_ne!(bg(&terminal, other), tint);

        assert!(move_to(&mut state, other));
        terminal.draw(|frame| super::draw(frame, &state)).unwrap();
        assert_eq!(bg(&terminal, other), tint);
        assert_eq!(
            bg(&terminal, (other.0 - 1, other.1)),
            tint,
            "gaps are tinted too"
        );

        assert!(move_to(&mut state, selected));
        terminal.draw(|frame| super::draw(frame, &state)).unwrap();
        assert_ne!(bg(&terminal, other), tint, "the tint left the old row");
        assert_eq!(bg(&terminal, selected), state.theme.selected_bg);
    }

    #[test]
    fn hovering_the_unselected_yolo_button_brightens_it() {
        let mut state = test_state(vec![session("a")]);
        handle_key(&mut state, key(KeyCode::Enter, KeyModifiers::NONE)).unwrap();
        let mut terminal = drawn(&state);
        let yolo = position_of(&terminal, "Yolo (y)");
        let before = terminal.backend().buffer()[yolo].fg;

        assert!(move_to(&mut state, yolo));
        terminal.draw(|frame| super::draw(frame, &state)).unwrap();

        assert_ne!(terminal.backend().buffer()[yolo].fg, before);
        assert_eq!(terminal.backend().buffer()[yolo].fg, state.theme.foreground);
    }

    #[test]
    fn pointer_shows_a_hand_over_click_targets() {
        let mut state = test_state(vibe_sessions(10));
        let terminal = drawn(&state);
        let row = position_of(&terminal, &state.visible[2].title);

        move_to(&mut state, row);
        assert_eq!(pointer_output(&mut state), "\x1b]22;pointer\x07");
        move_to(&mut state, (row.0 + 1, row.1));
        assert_eq!(pointer_output(&mut state), "", "the shape did not change");

        move_to(&mut state, (0, 0));
        assert_eq!(pointer_output(&mut state), "\x1b]22;default\x07");
    }

    #[test]
    fn pointer_follows_the_screen_under_a_still_mouse() {
        let mut state = test_state(vec![session("a")]);
        let terminal = drawn(&state);
        move_to(&mut state, position_of(&terminal, "▸"));
        assert_eq!(pointer_output(&mut state), "\x1b]22;pointer\x07");

        // A dialog opens over the row without the mouse moving.
        handle_key(&mut state, key(KeyCode::Enter, KeyModifiers::NONE)).unwrap();
        drawn(&state);
        super::mouse::refresh_hover(&mut state);

        assert_eq!(pointer_output(&mut state), "\x1b]22;default\x07");
    }
}
