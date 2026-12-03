use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};

use crate::config::{AGENT_ORDER, is_agent};
use crate::model::Session;
use crate::query::{Filter, parse_query};
use crate::search::SearchEngine;

use super::images::AgentImages;
use super::mouse::{ClickRegions, ClickTarget, LastClick};
use super::preview::render_preview_lines;
use super::text::char_to_byte_idx;
use super::theme::Theme;

const DATE_SUGGESTIONS: [&str; 4] = ["today", "yesterday", "week", "month"];

pub(super) const PENDING_SEARCH_STATUS: &str = "searching; press again when results update";
pub(super) const NOTICE_DURATION: Duration = Duration::from_secs(5);
/// Results loaded per search. Scrolling near the end loads this many more.
pub(super) const RESULTS_PAGE: usize = 100;
/// How close the selection gets to the last loaded result before the next
/// page loads.
const LOAD_MORE_MARGIN: usize = 20;

pub(super) enum ScanMessage {
    Progress {
        elapsed: Duration,
        new_or_modified: usize,
        deleted: usize,
        total: usize,
    },
    Finished {
        elapsed: Duration,
        new_or_modified: usize,
        deleted: usize,
        total: usize,
    },
    Failed {
        elapsed: Duration,
        error: String,
    },
}

pub(super) struct SearchRequest {
    pub(super) generation: u64,
    pub(super) query: String,
    pub(super) agent_filter: Option<String>,
    pub(super) directory_filter: Option<String>,
    pub(super) preserve_selection: Option<(String, String)>,
    pub(super) reload_index: bool,
    /// How many results to load.
    pub(super) limit: usize,
}

/// Loaded search results and the number of sessions that match in total.
pub(super) struct SearchPage {
    pub(super) sessions: Vec<Session>,
    pub(super) total: usize,
}

impl From<Vec<Session>> for SearchPage {
    /// A page that holds every match.
    fn from(sessions: Vec<Session>) -> Self {
        let total = sessions.len();
        Self { sessions, total }
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) enum PendingAction {
    Resume,
    Copy,
}

#[derive(Debug, Clone)]
pub(super) struct YoloModal {
    pub(super) action: PendingAction,
    pub(super) session: Session,
    pub(super) normal_command: Vec<String>,
    pub(super) yolo_command: Vec<String>,
    pub(super) selected: bool,
}

struct PreviewCache {
    session_id: String,
    mtime: f64,
    query: String,
    lines: Vec<ratatui::text::Line<'static>>,
}

pub(super) struct AppState {
    pub(super) engine: SearchEngine,
    preview_cache: RefCell<Option<PreviewCache>>,
    pub(super) visible: Vec<Session>,
    /// How many sessions match the search. `visible` holds the first ones.
    pub(super) match_count: usize,
    /// How many results the next search loads.
    result_limit: usize,
    pub(super) query: String,
    pub(super) cursor: usize,
    pub(super) selected: usize,
    /// First result row the list showed in the last drawn frame.
    pub(super) results_offset: Cell<usize>,
    /// Offset the preview shows. It eases toward `preview_scroll_target`.
    pub(super) preview_scroll: u16,
    pub(super) preview_scroll_target: u16,
    preview_scroll_limit: Cell<u16>,
    pub(super) agent_filter: Option<String>,
    pub(super) directory_filter: Option<String>,
    pub(super) yolo: bool,
    pub(super) scanning: bool,
    pub(super) status: String,
    status_expires_at: Option<Instant>,
    pub(super) refresh_status: String,
    pub(super) last_search_ms: f64,
    pub(super) show_preview: bool,
    pub(super) show_help: bool,
    pub(super) modal: Option<YoloModal>,
    /// Clickable areas of the last drawn frame.
    pub(super) click_regions: ClickRegions,
    pub(super) last_click: Option<LastClick>,
    /// Pointer position from the last mouse move.
    pub(super) mouse_position: Option<(u16, u16)>,
    /// Click target under the pointer.
    pub(super) hover: Option<ClickTarget>,
    /// Whether the terminal shows the hand pointer.
    pub(super) pointer_hand: bool,
    pub(super) images: Option<AgentImages>,
    pub(super) theme: Theme,
    search_generation: u64,
    applied_search_generation: u64,
    search_requested: bool,
    search_preserve_selection: Option<(String, String)>,
    search_reload_requested: bool,
}

impl AppState {
    /// Rendering the preview lowercases and highlights the full session
    /// content, so the result is cached per (session, mtime, query) instead
    /// of being recomputed on every frame while the user types.
    pub(super) fn preview_lines(&self, session: &Session) -> Vec<ratatui::text::Line<'static>> {
        let mut cache = self.preview_cache.borrow_mut();
        if let Some(cached) = cache.as_ref()
            && cached.session_id == session.id
            && cached.mtime == session.mtime
            && cached.query == self.query
        {
            return cached.lines.clone();
        }
        let lines = render_preview_lines(session, &self.query, &self.theme);
        *cache = Some(PreviewCache {
            session_id: session.id.clone(),
            mtime: session.mtime,
            query: self.query.clone(),
            lines: lines.clone(),
        });
        lines
    }

    pub(super) fn new(
        query: String,
        agent_filter: Option<String>,
        directory_filter: Option<String>,
        yolo: bool,
        engine: SearchEngine,
        images: Option<AgentImages>,
        theme: Theme,
    ) -> Self {
        let mut state = Self {
            engine,
            preview_cache: RefCell::new(None),
            visible: Vec::new(),
            match_count: 0,
            result_limit: RESULTS_PAGE,
            cursor: query.chars().count(),
            query,
            selected: 0,
            results_offset: Cell::new(0),
            preview_scroll: 0,
            preview_scroll_target: 0,
            preview_scroll_limit: Cell::new(u16::MAX),
            agent_filter,
            directory_filter,
            yolo,
            scanning: true,
            status: String::new(),
            status_expires_at: None,
            refresh_status: "refreshing session stores".to_string(),
            last_search_ms: 0.0,
            show_preview: true,
            show_help: false,
            modal: None,
            click_regions: ClickRegions::default(),
            last_click: None,
            mouse_position: None,
            hover: None,
            pointer_hand: false,
            images,
            theme,
            search_generation: 0,
            applied_search_generation: 0,
            search_requested: false,
            search_preserve_selection: None,
            search_reload_requested: false,
        };
        state.refresh_search();
        state
    }

    pub(super) fn refresh_search(&mut self) {
        self.refresh_search_inner(false);
    }

    fn refresh_search_inner(&mut self, preserve_selection: bool) {
        let selected_session = preserve_selection
            .then(|| self.selected_session_key())
            .flatten();
        self.search_requested = false;
        self.search_preserve_selection = None;
        self.search_reload_requested = false;
        self.search_generation = self.search_generation.saturating_add(1);
        self.applied_search_generation = self.search_generation;
        let start = Instant::now();
        let agent_filter = self.effective_agent_filter();
        let directory_filter = self.effective_directory_filter();
        self.result_limit = RESULTS_PAGE;
        (self.visible, self.match_count) = self
            .engine
            .search_result_with_total(
                &self.query,
                agent_filter.as_deref(),
                directory_filter.as_deref(),
                self.result_limit,
            )
            .unwrap_or_default();
        self.last_search_ms = start.elapsed().as_secs_f64() * 1000.0;
        self.update_selection_after_search(selected_session.as_ref());
        self.reset_preview_scroll();
    }

    /// Searches again for a changed query or filter, from the first page.
    pub(super) fn request_search(&mut self) {
        self.search_preserve_selection = None;
        self.result_limit = RESULTS_PAGE;
        self.search_requested = true;
    }

    pub(super) fn request_search_preserving_selection(&mut self, reload_index: bool) {
        self.search_reload_requested |= reload_index;
        if self.search_preserve_selection.is_none()
            && !self.search_requested
            && self.applied_search_generation == self.search_generation
        {
            self.search_preserve_selection = self.selected_session_key();
        }
        self.search_requested = true;
    }

    pub(super) fn take_search_request(&mut self) -> Option<SearchRequest> {
        if !self.search_requested {
            return None;
        }
        self.search_requested = false;
        self.search_generation = self.search_generation.saturating_add(1);
        let preserve_selection = self.search_preserve_selection.clone();
        let reload_index = self.search_reload_requested;
        self.search_reload_requested = false;
        Some(SearchRequest {
            generation: self.search_generation,
            query: self.query.clone(),
            agent_filter: self.effective_agent_filter(),
            directory_filter: self.effective_directory_filter(),
            preserve_selection,
            reload_index,
            limit: self.result_limit,
        })
    }

    /// Loads another page of results when the selection gets near the last
    /// loaded result and more sessions match. Returns whether it asked for a
    /// search.
    pub(super) fn load_more_if_needed(&mut self) -> bool {
        if self.search_pending()
            || self.result_limit >= self.match_count
            || self.selected + LOAD_MORE_MARGIN < self.visible.len()
        {
            return false;
        }
        self.result_limit += RESULTS_PAGE;
        self.request_search_preserving_selection(false);
        true
    }

    pub(super) fn apply_search_result(
        &mut self,
        generation: u64,
        page: impl Into<SearchPage>,
        elapsed_ms: f64,
        preserve_selection: Option<&(String, String)>,
    ) -> bool {
        if generation != self.search_generation {
            return false;
        }
        let page = page.into();
        let selected_session = preserve_selection.and_then(|_| self.selected_session_key());
        self.visible = page.sessions;
        self.match_count = page.total;
        self.last_search_ms = elapsed_ms;
        self.applied_search_generation = generation;
        self.update_selection_after_search(selected_session.as_ref());
        self.search_preserve_selection = None;
        // Loading more results or refreshing the index keeps the preview
        // where it was when the same session stays selected.
        if selected_session.is_none() || self.selected_session_key() != selected_session {
            self.reset_preview_scroll();
        }
        if self.status == PENDING_SEARCH_STATUS {
            self.status.clear();
        }
        true
    }

    pub(super) fn apply_search_error(&mut self, generation: u64, error: &str) -> bool {
        if generation != self.search_generation {
            return false;
        }
        self.applied_search_generation = generation;
        self.search_preserve_selection = None;
        self.set_status(format!("search failed: {error}"));
        true
    }

    /// Shows a status that stays until something replaces or clears it.
    pub(super) fn set_status(&mut self, message: impl Into<String>) {
        self.status = message.into();
        self.status_expires_at = None;
    }

    /// Shows action feedback that clears itself after `NOTICE_DURATION`.
    pub(super) fn show_notice(&mut self, message: impl Into<String>) {
        self.status = message.into();
        self.status_expires_at = Some(Instant::now() + NOTICE_DURATION);
    }

    /// Clears an expired notice and reports whether the footer changed.
    pub(super) fn expire_status(&mut self, now: Instant) -> bool {
        if self
            .status_expires_at
            .is_none_or(|expires_at| now < expires_at)
        {
            return false;
        }
        self.status.clear();
        self.status_expires_at = None;
        true
    }

    fn selected_session_key(&self) -> Option<(String, String)> {
        self.selected_session()
            .map(|session| (session.agent.clone(), session.id.clone()))
    }

    fn update_selection_after_search(&mut self, selected_session: Option<&(String, String)>) {
        if self.visible.is_empty() {
            self.selected = 0;
        } else if let Some((agent, id)) = selected_session {
            self.selected = self
                .visible
                .iter()
                .position(|session| session.agent == *agent && session.id == *id)
                .unwrap_or_else(|| self.selected.min(self.visible.len() - 1));
        } else {
            self.selected = 0;
        }
    }

    pub(super) fn search_pending(&self) -> bool {
        self.search_requested || self.applied_search_generation != self.search_generation
    }

    pub(super) fn selected_session(&self) -> Option<&Session> {
        self.visible.get(self.selected)
    }

    pub(super) fn move_selection(&mut self, delta: isize) {
        if self.visible.is_empty() {
            self.selected = 0;
            return;
        }
        let max = self.visible.len() as isize - 1;
        self.selected = (self.selected as isize + delta).clamp(0, max) as usize;
        self.reset_preview_scroll();
    }

    /// Selects the visible result at `index`. Selecting the current result
    /// keeps its preview scroll position.
    pub(super) fn select(&mut self, index: usize) {
        if index < self.visible.len() && index != self.selected {
            self.selected = index;
            self.reset_preview_scroll();
        }
    }

    /// Shows the top of the preview at once, without easing.
    fn reset_preview_scroll(&mut self) {
        self.preview_scroll = 0;
        self.preview_scroll_target = 0;
    }

    /// Moves the preview's scroll target, stopping where its last line
    /// reaches the bottom of the pane in the last drawn frame. The shown
    /// offset follows over the next frames: see `step_preview_scroll`.
    pub(super) fn scroll_preview(&mut self, delta: isize) {
        let limit = self.preview_scroll_limit.get();
        let current = self.preview_scroll_target.min(limit);
        let lines = u16::try_from(delta.unsigned_abs()).unwrap_or(u16::MAX);
        let next = if delta < 0 {
            current.saturating_sub(lines)
        } else {
            current.saturating_add(lines)
        };
        self.preview_scroll_target = next.min(limit);
    }

    /// Whether the shown preview offset still has to move toward its target.
    pub(super) fn preview_scrolling(&self) -> bool {
        let limit = self.preview_scroll_limit.get();
        self.preview_scroll.min(limit) != self.preview_scroll_target.min(limit)
    }

    /// Moves the shown preview offset one animation frame toward its target.
    pub(super) fn step_preview_scroll(&mut self) {
        let limit = self.preview_scroll_limit.get();
        self.preview_scroll_target = self.preview_scroll_target.min(limit);
        self.preview_scroll =
            ease_toward(self.preview_scroll.min(limit), self.preview_scroll_target);
    }

    /// Sets the largest offset that keeps the preview's last line on screen.
    /// Drawing sets it because it depends on how lines wrap in the pane.
    pub(super) fn set_preview_scroll_limit(&self, limit: u16) {
        self.preview_scroll_limit.set(limit);
    }

    pub(super) fn active_agent_filter(&self) -> Option<String> {
        if query_has_agent_filter(&self.query) {
            single_query_agent_filter(&self.query)
        } else {
            self.agent_filter.clone()
        }
    }

    pub(super) fn active_agent_filters(&self) -> Vec<String> {
        if query_has_agent_filter(&self.query) {
            query_agent_filters(&self.query)
        } else {
            self.agent_filter.iter().cloned().collect()
        }
    }

    pub(super) fn all_agent_filter_active(&self) -> bool {
        self.agent_filter.is_none() && !query_has_agent_filter(&self.query)
    }

    pub(super) fn agent_filters_with_sessions(&self) -> Vec<(&'static str, usize)> {
        AGENT_ORDER
            .iter()
            .filter_map(|agent| {
                let count = self.engine.count_for_agent(Some(agent));
                (count > 0).then_some((*agent, count))
            })
            .collect()
    }

    pub(super) fn count_agent_filter(&self) -> Option<String> {
        if let Some(agent) = single_query_agent_filter(&self.query) {
            return Some(agent);
        }
        if query_has_agent_filter(&self.query) {
            return None;
        }
        self.agent_filter.clone()
    }

    pub(super) fn suggestion_suffix(&self) -> Option<String> {
        let suggestion = search_suggestion(&self.query, self.cursor)?;
        suggestion
            .strip_prefix(&self.query)
            .filter(|suffix| !suffix.is_empty())
            .map(ToString::to_string)
    }

    pub(super) fn accept_suggestion(&mut self) -> bool {
        let Some(suggestion) = search_suggestion(&self.query, self.cursor) else {
            return false;
        };
        self.cursor = suggestion.chars().count();
        self.query = suggestion;
        self.clear_explicit_filter_if_query_has_agent();
        self.request_search();
        true
    }

    pub(super) fn cycle_agent(&mut self, reverse: bool) {
        let available = self.agent_filters_with_sessions();
        let active = self.active_agent_filter();
        let current = active
            .as_deref()
            .and_then(|agent| {
                available
                    .iter()
                    .position(|(candidate, _)| *candidate == agent)
            })
            .map(|idx| idx + 1)
            .unwrap_or(0);
        let len = available.len() + 1;
        let next = if reverse {
            (current + len - 1) % len
        } else {
            (current + 1) % len
        };
        let next_agent = if next == 0 {
            None
        } else {
            Some(available[next - 1].0.to_string())
        };
        self.set_agent_filter(next_agent.as_deref());
    }

    /// Filters by `agent`, or shows all agents for `None`, by rewriting the
    /// `agent:` keyword in the query.
    pub(super) fn set_agent_filter(&mut self, agent: Option<&str>) {
        self.query = update_agent_in_query(&self.query, agent);
        self.cursor = self.query.chars().count();
        self.agent_filter = None;
        self.request_search();
    }

    pub(super) fn insert_char(&mut self, ch: char) {
        let byte_idx = char_to_byte_idx(&self.query, self.cursor);
        self.query.insert(byte_idx, ch);
        self.cursor += 1;
        self.clear_explicit_filter_if_query_has_agent();
        self.request_search();
    }

    pub(super) fn backspace(&mut self) {
        self.delete_char_range(self.cursor.saturating_sub(1), self.cursor);
    }

    pub(super) fn delete(&mut self) {
        self.delete_char_range(self.cursor, self.cursor.saturating_add(1));
    }

    pub(super) fn delete_to_start(&mut self) {
        self.delete_char_range(0, self.cursor);
    }

    pub(super) fn delete_previous_word(&mut self) {
        let chars: Vec<_> = self.query.chars().collect();
        let mut start = self.cursor.min(chars.len());
        while start > 0 && chars[start - 1].is_whitespace() {
            start -= 1;
        }
        while start > 0 && !chars[start - 1].is_whitespace() {
            start -= 1;
        }
        self.delete_char_range(start, self.cursor);
    }

    fn delete_char_range(&mut self, start: usize, end: usize) {
        let char_count = self.query.chars().count();
        let start = start.min(char_count);
        let end = end.min(char_count);
        if start >= end {
            return;
        }
        let start_byte = char_to_byte_idx(&self.query, start);
        let end_byte = char_to_byte_idx(&self.query, end);
        self.query.replace_range(start_byte..end_byte, "");
        self.cursor = start;
        self.clear_explicit_filter_if_query_has_agent();
        self.request_search();
    }

    fn effective_agent_filter(&self) -> Option<String> {
        if query_has_agent_filter(&self.query) {
            None
        } else {
            self.agent_filter.clone()
        }
    }

    fn effective_directory_filter(&self) -> Option<String> {
        if query_has_directory_filter(&self.query) {
            None
        } else {
            self.directory_filter.clone()
        }
    }

    fn clear_explicit_filter_if_query_has_agent(&mut self) {
        if query_has_agent_filter(&self.query) {
            self.agent_filter = None;
        }
    }
}

/// Fraction of the remaining scroll distance the preview covers per frame.
const PREVIEW_SCROLL_EASE: f32 = 0.3;

/// Returns the next offset on an ease-out glide from `current` to `target`.
/// Each frame covers part of the remaining distance and at least one line, so
/// the glide slows near the end and always finishes.
fn ease_toward(current: u16, target: u16) -> u16 {
    let distance = current.abs_diff(target);
    if distance == 0 {
        return target;
    }
    let step = ((f32::from(distance) * PREVIEW_SCROLL_EASE).round() as u16).clamp(1, distance);
    if current < target {
        current + step
    } else {
        current - step
    }
}

fn query_agent_filters(query: &str) -> Vec<String> {
    parse_query(query)
        .agent
        .map(valid_included_agents)
        .unwrap_or_default()
}

fn valid_included_agents(filter: Filter) -> Vec<String> {
    filter
        .include
        .into_iter()
        .filter_map(normalize_agent)
        .fold(Vec::new(), |mut agents, agent| {
            if !agents.contains(&agent) {
                agents.push(agent);
            }
            agents
        })
}

fn single_query_agent_filter(query: &str) -> Option<String> {
    let filter = parse_query(query).agent?;
    if !filter.exclude.is_empty() {
        return None;
    }
    let agents = valid_included_agents(filter);
    match agents.as_slice() {
        [agent] => Some(agent.clone()),
        _ => None,
    }
}

fn normalize_agent(agent: String) -> Option<String> {
    let agent = agent.to_ascii_lowercase();
    is_agent(&agent).then_some(agent)
}

fn query_has_agent_filter(query: &str) -> bool {
    parse_query(query).agent.is_some()
}

fn query_has_directory_filter(query: &str) -> bool {
    parse_query(query).directory.is_some()
}

fn update_agent_in_query(query: &str, agent: Option<&str>) -> String {
    let mut parts: Vec<_> = query
        .split_whitespace()
        .map(ToString::to_string)
        .filter(|part| !is_agent_keyword(part))
        .collect();
    if let Some(agent) = agent {
        parts.push(format!("agent:{agent}"));
    }
    parts.join(" ")
}

fn is_agent_keyword(token: &str) -> bool {
    token
        .strip_prefix('-')
        .unwrap_or(token)
        .starts_with("agent:")
}

fn search_suggestion(query: &str, cursor: usize) -> Option<String> {
    if cursor != query.chars().count() {
        return None;
    }
    let cursor_idx = char_to_byte_idx(query, cursor);
    let before_cursor = &query[..cursor_idx];
    let token_start = before_cursor
        .char_indices()
        .rev()
        .find(|(_, ch)| ch.is_whitespace())
        .map(|(idx, ch)| idx + ch.len_utf8())
        .unwrap_or(0);
    let token = &before_cursor[token_start..];
    let (negated, token) = token
        .strip_prefix('-')
        .map(|token| ("-", token))
        .unwrap_or(("", token));
    if let Some(value) = token.strip_prefix("agent:") {
        return complete_keyword(query, token_start, negated, "agent:", value, &AGENT_ORDER);
    }
    if let Some(value) = token.strip_prefix("date:") {
        return complete_keyword(
            query,
            token_start,
            negated,
            "date:",
            value,
            &DATE_SUGGESTIONS,
        );
    }
    None
}

fn complete_keyword(
    query: &str,
    token_start: usize,
    negated: &str,
    keyword: &str,
    value: &str,
    values: &[&str],
) -> Option<String> {
    if value.is_empty() {
        return None;
    }
    let (value_prefix, partial) = value
        .strip_prefix('!')
        .map(|partial| ("!", partial))
        .unwrap_or(("", value));
    if partial.is_empty() {
        return None;
    }
    let partial = partial.to_ascii_lowercase();
    let completion = values.iter().find(|candidate| {
        candidate.starts_with(&partial) && candidate.to_ascii_lowercase() != partial
    })?;
    Some(format!(
        "{}{}{}{}{}",
        &query[..token_start],
        negated,
        keyword,
        value_prefix,
        completion
    ))
}

pub(super) fn handle_scan_message(state: &mut AppState, message: ScanMessage) {
    match message {
        ScanMessage::Progress {
            elapsed,
            new_or_modified,
            deleted,
            total,
        } => {
            state.refresh_status =
                refresh_status("refreshing", total, new_or_modified, deleted, elapsed);
            state.request_search_preserving_selection(true);
        }
        ScanMessage::Finished {
            elapsed,
            new_or_modified,
            deleted,
            total,
        } => {
            let _ = state.engine.reload();
            state.scanning = false;
            state.refresh_status =
                refresh_status("refreshed", total, new_or_modified, deleted, elapsed);
            state.request_search_preserving_selection(true);
        }
        ScanMessage::Failed { elapsed, error } => {
            state.scanning = false;
            state.refresh_status =
                format!("refresh failed after {}: {error}", elapsed_label(elapsed));
        }
    }
}

fn refresh_status(
    label: &str,
    total: usize,
    new_or_modified: usize,
    deleted: usize,
    elapsed: Duration,
) -> String {
    let mut status = format!("{label}: {total} sessions, {new_or_modified} changed");
    if deleted > 0 {
        status.push_str(&format!(", {deleted} deleted"));
    }
    status.push_str(&format!(", {}", elapsed_label(elapsed)));
    status
}

fn elapsed_label(elapsed: Duration) -> String {
    let seconds = elapsed.as_secs_f64();
    if seconds >= 1.0 {
        format!("{seconds:.1}s")
    } else {
        format!("{:.0}ms", seconds * 1000.0)
    }
}
