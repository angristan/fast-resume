use ratatui::layout::{Constraint, Direction, Layout, Margin, Rect};
use ratatui::prelude::Frame;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{
    Block, BorderType, Borders, Clear, Padding, Paragraph, Scrollbar, ScrollbarOrientation,
    ScrollbarState, Wrap,
};
use ratatui_image::{Image as TuiImage, protocol::Protocol};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::config::{AGENTS, VERSION};
use crate::model::Session;

use super::layout::{self, MainLayout};
use super::mouse::{ClickRegions, ClickTarget};
use super::state::{AppState, PendingAction, YoloModal};
use super::text::{
    age_style, display_width_until, line_width, search_query_spans, shell_quote, time_ago, truncate,
};
use super::theme::Theme;
const SEARCH_PLACEHOLDER: &str = "Search titles, messages, paths. Try agent:claude";

pub(super) fn draw(frame: &mut Frame, state: &AppState) {
    let area = frame.area();
    state.click_regions.clear();
    let layout = layout::app(area, state.show_preview);

    draw_header(frame, layout.header, state);
    draw_search(frame, layout.search, state);
    draw_filters(frame, layout.filters, state);
    draw_main(frame, layout.main, state);
    draw_footer(frame, layout.footer, state);

    if state.show_help {
        draw_help_modal(frame, area, &state.theme, &state.click_regions);
    } else if let Some(modal) = &state.modal {
        let hovered = match state.hover {
            Some(ClickTarget::YoloButton { yolo }) => Some(yolo),
            _ => None,
        };
        draw_yolo_modal(
            frame,
            area,
            modal,
            hovered,
            &state.theme,
            &state.click_regions,
        );
    }
}

fn draw_header(frame: &mut Frame, area: Rect, state: &AppState) {
    frame.render_widget(Paragraph::new(header_line(state, area.width)), area);
}

fn header_line(state: &AppState, width: u16) -> Line<'static> {
    let left_spans = vec![
        Span::styled("fast-resume", Style::new().bold().fg(state.theme.accent)),
        Span::raw(format!(" v{VERSION}")),
    ];
    let count_agent_filter = state.count_agent_filter();
    let count = state.engine.count_for_agent(count_agent_filter.as_deref());
    // Results load in pages, so the list can hold fewer than all matches.
    let shown = if state.visible.len() < state.match_count {
        format!("{} of {}", state.visible.len(), state.match_count)
    } else {
        state.visible.len().to_string()
    };
    let right = format!(
        "{shown} shown / {count} indexed   {:.1}ms",
        state.last_search_ms
    );
    let right_width = right.width();
    let mut spans = left_spans;
    let refresh_gap = if state.refresh_status.is_empty() {
        0
    } else {
        2
    };
    let base_width = line_width(&Line::from(spans.clone())) + right_width + refresh_gap + 2;
    let refresh_width = (width as usize).saturating_sub(base_width);
    if !state.refresh_status.is_empty() && refresh_width >= 4 {
        let style = if state.scanning {
            Style::new().fg(state.theme.warning)
        } else {
            Style::new().fg(state.theme.muted)
        };
        spans.push(Span::raw("  "));
        spans.push(Span::styled(
            truncate(&state.refresh_status, refresh_width),
            style,
        ));
    }

    let pad = (width as usize)
        .saturating_sub(line_width(&Line::from(spans.clone())))
        .saturating_sub(right_width);
    spans.push(Span::raw(" ".repeat(pad as usize)));
    spans.push(Span::styled(right, Style::new().fg(state.theme.muted)));
    Line::from(spans)
}

fn draw_search(frame: &mut Frame, area: Rect, state: &AppState) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(state.theme.accent))
        .title(" Search ");
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let prompt = Span::styled(" / ", Style::new().fg(state.theme.accent).bold());
    let input_width = inner.width.saturating_sub(3) as usize;
    let mut spans = vec![prompt];
    if state.query.is_empty() {
        if input_width > 0 {
            spans.push(Span::styled(
                truncate(SEARCH_PLACEHOLDER, input_width),
                Style::new().fg(state.theme.muted).italic(),
            ));
        }
    } else {
        let (visible_query, visible_cursor) =
            search_input_view(&state.query, state.cursor, input_width);
        spans.extend(search_query_spans(&visible_query, &state.theme));
        if visible_cursor == visible_query.chars().count()
            && let Some(suffix) = state.suggestion_suffix()
        {
            let remaining = input_width.saturating_sub(visible_query.width());
            if remaining > 0 {
                spans.push(Span::styled(
                    truncate(&suffix, remaining),
                    Style::new().fg(state.theme.muted),
                ));
            }
        }
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), inner);

    let cursor_x =
        inner.x + 3 + search_input_view(&state.query, state.cursor, input_width).1 as u16;
    if cursor_x < inner.right() {
        frame.set_cursor_position((cursor_x, inner.y));
    }
}

fn search_input_view(query: &str, cursor: usize, width: usize) -> (String, usize) {
    if width == 0 {
        return (String::new(), 0);
    }

    let cursor_col = display_width_until(query, cursor);
    let start_col = cursor_col.saturating_sub(width.saturating_sub(1));
    let mut current_col = 0usize;
    let mut start_char = 0usize;
    for (idx, ch) in query.chars().enumerate() {
        let next_col = current_col + ch.width().unwrap_or(0);
        if next_col > start_col {
            start_char = idx;
            break;
        }
        current_col = next_col;
        start_char = idx + 1;
    }

    let actual_start_col = display_width_until(query, start_char);
    let cursor_in_view = cursor_col.saturating_sub(actual_start_col);
    let mut out = String::new();
    for ch in query.chars().skip(start_char) {
        let ch_width = ch.width().unwrap_or(0);
        if out.width() + ch_width > width {
            break;
        }
        out.push(ch);
    }

    (out, cursor_in_view.min(width.saturating_sub(1)))
}

fn draw_filters(frame: &mut Frame, area: Rect, state: &AppState) {
    if area.width == 0 || area.height == 0 {
        return;
    }

    let active_agents = state.active_agent_filters();
    let available_agents = state.agent_filters_with_sessions();
    let tabs: Vec<_> = available_agents
        .iter()
        .map(|(agent, count)| {
            let config = AGENTS.get(agent).expect("known agent");
            AgentFilterTab {
                label: config.badge,
                count: *count,
                has_icon: state
                    .images
                    .as_ref()
                    .is_some_and(|images| images.row.contains_key(*agent)),
                active: active_agents.iter().any(|active| active == agent),
            }
        })
        .collect();
    let filter_layout = plan_filter_layout(area.width, &tabs, state.all_agent_filter_active());
    let mut x = area.x;
    let tab_area = |from: u16, to: u16| {
        let to = to.min(area.right());
        Rect::new(from, area.y, to.saturating_sub(from), 1)
    };
    if filter_layout.show_all {
        let next = draw_filter_tab(
            frame,
            area,
            x,
            "All",
            None,
            state.all_agent_filter_active(),
            state.hover == Some(ClickTarget::AgentTab(None)),
            state.theme.foreground,
            None,
            &state.theme,
        );
        state
            .click_regions
            .add(tab_area(x, next), ClickTarget::AgentTab(None));
        x = next;
    }
    for (index, (agent, _)) in available_agents.iter().enumerate() {
        if !filter_layout.visible_agents.contains(&index) {
            continue;
        }
        let config = AGENTS.get(agent).expect("known agent");
        let count = filter_layout.show_counts.then_some(tabs[index].count);
        let active = active_agents.iter().any(|active| active == agent);
        let icon = filter_layout
            .show_icons
            .then(|| {
                state
                    .images
                    .as_ref()
                    .and_then(|images| images.row.get(*agent))
            })
            .flatten();
        let label = if filter_layout.show_labels || icon.is_none() {
            config.badge
        } else {
            ""
        };
        let next = draw_filter_tab(
            frame,
            area,
            x,
            label,
            count,
            active,
            state.hover == Some(ClickTarget::AgentTab(Some(*agent))),
            state.theme.agent_color(config),
            icon,
            &state.theme,
        );
        state
            .click_regions
            .add(tab_area(x, next), ClickTarget::AgentTab(Some(*agent)));
        x = next;
    }
}

#[derive(Clone, Copy)]
struct AgentFilterTab<'a> {
    label: &'a str,
    count: usize,
    has_icon: bool,
    active: bool,
}

#[derive(Debug, PartialEq, Eq)]
struct FilterLayout {
    show_all: bool,
    show_counts: bool,
    show_icons: bool,
    show_labels: bool,
    visible_agents: std::ops::Range<usize>,
}

fn plan_filter_layout(width: u16, tabs: &[AgentFilterTab<'_>], all_active: bool) -> FilterLayout {
    for (show_counts, show_icons, show_labels) in [
        (true, true, true),
        (false, true, true),
        (false, false, true),
        (false, true, false),
    ] {
        let total_width = filter_tab_width("All", None, false)
            + tabs
                .iter()
                .map(|tab| {
                    let label = filter_tab_label(tab, show_icons, show_labels);
                    filter_tab_width(
                        label,
                        show_counts.then_some(tab.count),
                        show_icons && tab.has_icon,
                    )
                })
                .sum::<u16>();
        if total_width <= width {
            return FilterLayout {
                show_all: true,
                show_counts,
                show_icons,
                show_labels,
                visible_agents: 0..tabs.len(),
            };
        }
    }

    let show_counts = false;
    let show_icons = true;
    let show_labels = false;
    let tab_widths: Vec<_> = tabs
        .iter()
        .map(|tab| {
            filter_tab_width(
                filter_tab_label(tab, show_icons, show_labels),
                None,
                tab.has_icon,
            )
        })
        .collect();
    let all_width = filter_tab_width("All", None, false);
    let active_index = tabs.iter().position(|tab| tab.active);
    let show_all =
        all_active || active_index.is_none_or(|index| all_width + tab_widths[index] <= width);
    let available = width.saturating_sub(if show_all { all_width } else { 0 });
    let anchor = active_index.unwrap_or(0);
    let mut start = anchor;
    let mut used = tab_widths.get(anchor).copied().unwrap_or(0);
    while start > 0 && used.saturating_add(tab_widths[start - 1]) <= available {
        start -= 1;
        used = used.saturating_add(tab_widths[start]);
    }
    let mut end = (anchor + 1).min(tabs.len());
    while end < tabs.len() && used.saturating_add(tab_widths[end]) <= available {
        used = used.saturating_add(tab_widths[end]);
        end += 1;
    }

    FilterLayout {
        show_all,
        show_counts,
        show_icons,
        show_labels,
        visible_agents: start..end,
    }
}

fn filter_tab_label<'a>(
    tab: &'a AgentFilterTab<'a>,
    show_icons: bool,
    show_labels: bool,
) -> &'a str {
    if show_labels || !show_icons || !tab.has_icon {
        tab.label
    } else {
        ""
    }
}

fn filter_tab_width(label: &str, count: Option<usize>, has_icon: bool) -> u16 {
    (label.width() + count_suffix(count).width()) as u16 + if has_icon { 5 } else { 3 }
}

fn compact_count(count: usize) -> String {
    if count < 1_000 {
        return count.to_string();
    }
    if count < 10_000 {
        let tenths = (count + 50) / 100;
        return if tenths.is_multiple_of(10) {
            format!("{}k", tenths / 10)
        } else {
            format!("{}.{}k", tenths / 10, tenths % 10)
        };
    }
    if count < 1_000_000 {
        return format!("{}k", (count + 500) / 1_000);
    }
    format!("{}m", (count + 500_000) / 1_000_000)
}

fn count_suffix(count: Option<usize>) -> String {
    match count {
        Some(0) | None => String::new(),
        Some(count) => format!(" · {}", compact_count(count)),
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_filter_tab(
    frame: &mut Frame,
    area: Rect,
    x: u16,
    label: &str,
    count: Option<usize>,
    active: bool,
    hovered: bool,
    color: Color,
    icon: Option<&Protocol>,
    theme: &Theme,
) -> u16 {
    let has_icon = icon.is_some();
    let suffix = count_suffix(count);
    let label_width = (label.width() + suffix.width()) as u16;
    let tab_width = filter_tab_width(label, count, has_icon);
    if x >= area.right() {
        return x.saturating_add(tab_width);
    }

    // The active tab and the tab under the pointer share the tinted
    // background. Only the active tab gets the bar and bold label.
    let background_style = if active || hovered {
        Style::new().bg(theme.filter_selected_bg)
    } else {
        Style::new()
    };
    let label_style = if active {
        background_style.fg(color).add_modifier(Modifier::BOLD)
    } else {
        background_style.fg(color)
    };
    let count_style = if active || hovered {
        background_style.fg(theme.secondary)
    } else {
        Style::new().fg(theme.muted)
    };
    let label_line = || {
        Line::from(vec![
            Span::styled(label.to_string(), label_style),
            Span::styled(suffix.clone(), count_style),
        ])
    };

    let visible_width = tab_width.min(area.right().saturating_sub(x));
    frame.render_widget(
        Paragraph::new(" ".repeat(visible_width as usize)).style(background_style),
        Rect::new(x, area.y, visible_width, 1),
    );
    if active {
        frame.render_widget(
            Paragraph::new("▌").style(
                Style::new()
                    .fg(color)
                    .bg(theme.filter_selected_bg)
                    .add_modifier(Modifier::BOLD),
            ),
            Rect::new(x, area.y, 1.min(visible_width), 1),
        );
    }

    if let Some(protocol) = icon {
        if x + 1 < area.right() {
            let icon_width = 2.min(area.right().saturating_sub(x + 1));
            frame.render_widget(
                TuiImage::new(protocol).allow_clipping(true),
                Rect::new(x + 1, area.y, icon_width, 1),
            );
        }
        if x + 4 < area.right() {
            frame.render_widget(
                Paragraph::new(label_line()),
                Rect::new(x + 4, area.y, label_width.min(area.right() - (x + 4)), 1),
            );
        }
    } else if x + 1 < area.right() {
        frame.render_widget(
            Paragraph::new(label_line()),
            Rect::new(x + 1, area.y, label_width.min(area.right() - (x + 1)), 1),
        );
    }

    x.saturating_add(tab_width)
}

fn draw_main(frame: &mut Frame, layout: MainLayout, state: &AppState) {
    draw_results(frame, layout.results(), state);
    if let Some(preview) = layout.preview() {
        draw_preview(frame, preview, state);
    }
}

fn draw_results(frame: &mut Frame, area: Rect, state: &AppState) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(state.theme.panel_border))
        .title(" Sessions ");
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.height == 0 || inner.width == 0 {
        return;
    }

    let columns = result_columns(inner.width);
    draw_result_header(frame, inner, columns, &state.theme);

    let rows_area = Rect::new(
        inner.x,
        inner.y.saturating_add(1),
        inner.width,
        inner.height.saturating_sub(1),
    );

    if state.visible.is_empty() {
        frame.render_widget(
            Paragraph::new("  No sessions found")
                .style(Style::new().fg(state.theme.muted).italic()),
            rows_area,
        );
        return;
    }

    let max_rows = rows_area.height as usize;
    if max_rows == 0 {
        return;
    }
    let start = results_offset(
        state.results_offset.get(),
        state.selected,
        max_rows,
        state.visible.len(),
    );
    state.results_offset.set(start);
    let end = (start + max_rows).min(state.visible.len());

    for (screen_row, session) in state.visible[start..end].iter().enumerate() {
        let row_y = rows_area.y + screen_row as u16;
        draw_result_row(
            frame,
            rows_area,
            row_y,
            columns,
            session,
            start + screen_row,
            state,
        );
        state.click_regions.add(
            Rect::new(rows_area.x, row_y, rows_area.width, 1),
            ClickTarget::Result(start + screen_row),
        );
    }

    let max_offset = state.visible.len().saturating_sub(max_rows);
    if max_offset > 0 {
        draw_border_scrollbar(frame, area, rows_area, max_offset, start, state);
    }
}

/// Returns the first result row to show. It keeps the previous frame's first
/// row and scrolls only as far as needed to keep `selected` on screen, the
/// way ratatui's `List` and `Table` do.
fn results_offset(previous: usize, selected: usize, rows: usize, len: usize) -> usize {
    let offset = previous.min(len.saturating_sub(rows));
    if selected < offset {
        selected
    } else if selected >= offset + rows {
        selected + 1 - rows
    } else {
        offset
    }
}

#[derive(Clone, Copy)]
struct ResultColumns {
    agent_x: u16,
    agent_w: u16,
    title_x: u16,
    title_w: u16,
    dir_x: u16,
    dir_w: u16,
    turns_x: u16,
    turns_w: u16,
    age_x: u16,
    age_w: u16,
}

fn result_columns(width: u16) -> ResultColumns {
    let (agent_w, dir_w, turns_w, age_w) = if width >= 100 {
        (15, 32, 7, 10)
    } else if width >= 72 {
        (13, 22, 6, 9)
    } else {
        (13, 0, 5, 8)
    };
    let fixed = agent_w + dir_w + turns_w + age_w + 4;
    let title_w = width.saturating_sub(fixed).max(16);
    let agent_x = 0;
    let title_x = agent_x + agent_w + 1;
    let dir_x = title_x + title_w + 1;
    let turns_x = dir_x + dir_w + 1;
    let age_x = turns_x + turns_w + 1;
    ResultColumns {
        agent_x,
        agent_w,
        title_x,
        title_w,
        dir_x,
        dir_w,
        turns_x,
        turns_w,
        age_x,
        age_w,
    }
}

fn agent_badge(agent: &str) -> &str {
    AGENTS
        .get(agent)
        .map(|config| config.badge)
        .unwrap_or(agent)
}

fn draw_result_header(frame: &mut Frame, inner: Rect, columns: ResultColumns, theme: &Theme) {
    let style = Style::new().fg(theme.secondary).bold();
    draw_cell(
        frame,
        inner,
        columns.agent_x,
        0,
        columns.agent_w,
        "  Agent",
        style,
    );
    draw_cell(
        frame,
        inner,
        columns.title_x,
        0,
        columns.title_w,
        "Title",
        style,
    );
    if columns.dir_w > 0 {
        draw_cell(
            frame,
            inner,
            columns.dir_x,
            0,
            columns.dir_w,
            "Directory",
            style,
        );
    }
    draw_cell(
        frame,
        inner,
        columns.turns_x,
        0,
        columns.turns_w,
        "Turns",
        style,
    );
    draw_cell(frame, inner, columns.age_x, 0, columns.age_w, "Age", style);
}

fn draw_result_row(
    frame: &mut Frame,
    rows_area: Rect,
    row_y: u16,
    columns: ResultColumns,
    session: &Session,
    index: usize,
    state: &AppState,
) {
    let selected = index == state.selected;
    let row_style = if selected {
        Style::new()
            .bg(state.theme.selected_bg)
            .fg(state.theme.selected_fg)
    } else if state.hover == Some(ClickTarget::Result(index)) {
        Style::new().bg(state.theme.filter_selected_bg)
    } else {
        Style::new()
    };
    frame.render_widget(
        Paragraph::new(" ".repeat(rows_area.width as usize)).style(row_style),
        Rect::new(rows_area.x, row_y, rows_area.width, 1),
    );

    let agent_config = AGENTS.get(session.agent.as_str());
    let agent_color = agent_config
        .map(|agent| state.theme.agent_color(agent))
        .unwrap_or(state.theme.foreground);
    let agent_label = agent_badge(&session.agent);
    let pointer = if selected { "▸" } else { " " };
    draw_cell(
        frame,
        rows_area,
        0,
        row_y - rows_area.y,
        1,
        pointer,
        row_style,
    );

    let label_x = if let Some(protocol) = state
        .images
        .as_ref()
        .and_then(|images| images.row.get(&session.agent))
    {
        frame.render_widget(
            TuiImage::new(protocol).allow_clipping(true),
            Rect::new(rows_area.x + 2, row_y, 2, 1),
        );
        5
    } else {
        2
    };

    draw_cell(
        frame,
        rows_area,
        label_x,
        row_y - rows_area.y,
        columns.agent_w.saturating_sub(label_x),
        &truncate(
            agent_label,
            columns.agent_w.saturating_sub(label_x) as usize,
        ),
        row_style.fg(agent_color).add_modifier(Modifier::BOLD),
    );
    draw_cell(
        frame,
        rows_area,
        columns.title_x,
        row_y - rows_area.y,
        columns.title_w,
        &truncate(&session.title, columns.title_w as usize),
        row_style,
    );
    if columns.dir_w > 0 {
        draw_cell(
            frame,
            rows_area,
            columns.dir_x,
            row_y - rows_area.y,
            columns.dir_w,
            &truncate(&session.display_directory(), columns.dir_w as usize),
            row_style.fg(state.theme.muted),
        );
    }
    draw_cell(
        frame,
        rows_area,
        columns.turns_x,
        row_y - rows_area.y,
        columns.turns_w,
        &session.message_count.to_string(),
        row_style,
    );
    draw_cell(
        frame,
        rows_area,
        columns.age_x,
        row_y - rows_area.y,
        columns.age_w,
        &time_ago(session.timestamp),
        age_style(session.timestamp, &state.theme).bg(row_style.bg.unwrap_or(Color::Reset)),
    );
}

fn draw_cell(frame: &mut Frame, area: Rect, x: u16, y: u16, width: u16, text: &str, style: Style) {
    if width == 0 || x >= area.width || y >= area.height {
        return;
    }
    frame.render_widget(
        Paragraph::new(truncate(text, width as usize)).style(style),
        Rect::new(area.x + x, area.y + y, width.min(area.width - x), 1),
    );
}

fn draw_preview(frame: &mut Frame, area: Rect, state: &AppState) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(state.theme.panel_border))
        .title(" Preview ");
    let inner = block.inner(area).inner(Margin {
        vertical: 0,
        horizontal: 1,
    });
    frame.render_widget(block, area);

    let Some(session) = state.selected_session() else {
        state.set_preview_scroll_limit(0);
        frame.render_widget(
            Paragraph::new("No session selected").style(Style::new().fg(state.theme.muted)),
            inner,
        );
        return;
    };

    let agent_color = AGENTS
        .get(session.agent.as_str())
        .map(|agent| state.theme.agent_color(agent))
        .unwrap_or(state.theme.foreground);
    let header_lines = vec![
        Line::from(vec![
            Span::styled(&session.agent, Style::new().fg(agent_color).bold()),
            Span::raw("  "),
            Span::styled(&session.title, Style::new().bold()),
        ]),
        Line::from(vec![
            Span::styled(
                session.display_directory(),
                Style::new().fg(state.theme.muted),
            ),
            Span::raw("  "),
            Span::styled(
                session.timestamp.format("%Y-%m-%d %H:%M").to_string(),
                Style::new().fg(state.theme.muted),
            ),
        ]),
    ];

    let mut body_area = inner;
    if let Some(protocol) = state
        .images
        .as_ref()
        .and_then(|images| images.preview.get(&session.agent))
        && inner.width > 48
        && inner.height > 7
    {
        let logo_area = Rect::new(inner.right().saturating_sub(8), inner.y, 8, 4);
        let text_area = Rect::new(inner.x, inner.y, inner.width.saturating_sub(9), 3);
        frame.render_widget(Paragraph::new(Text::from(header_lines.clone())), text_area);
        frame.render_widget(TuiImage::new(protocol).allow_clipping(true), logo_area);
        body_area = Rect::new(
            inner.x,
            inner.y + 4,
            inner.width,
            inner.height.saturating_sub(4),
        );
    }

    let mut lines = if body_area.y == inner.y {
        let mut lines = header_lines;
        lines.push(Line::raw(""));
        lines
    } else {
        Vec::new()
    };

    lines.extend(state.preview_lines(session).into_iter().take(220));

    let paragraph = Paragraph::new(Text::from(lines)).wrap(Wrap { trim: false });
    let overflow = paragraph
        .line_count(body_area.width)
        .saturating_sub(body_area.height.into());
    let limit = u16::try_from(overflow).unwrap_or(u16::MAX);
    state.set_preview_scroll_limit(limit);
    let offset = state.preview_scroll.min(limit);
    frame.render_widget(paragraph.scroll((offset, 0)), body_area);
    if limit > 0 {
        draw_border_scrollbar(
            frame,
            area,
            body_area,
            usize::from(limit),
            usize::from(offset),
            state,
        );
    }
}

/// Draws a scroll thumb over the right border of the pane `area`, beside its
/// scrolling `rows`. The border shows through as the track. `max_offset` is
/// the largest offset, in rows, that keeps the last row on screen.
fn draw_border_scrollbar(
    frame: &mut Frame,
    area: Rect,
    rows: Rect,
    max_offset: usize,
    offset: usize,
    state: &AppState,
) {
    let track = Rect::new(area.right().saturating_sub(1), rows.y, 1, rows.height);
    // ratatui counts scroll positions, so the last one is `max_offset`.
    let mut scrollbar_state = ScrollbarState::new(max_offset + 1)
        .viewport_content_length(usize::from(rows.height))
        .position(offset);
    frame.render_stateful_widget(
        Scrollbar::new(ScrollbarOrientation::VerticalRight)
            .begin_symbol(None)
            .end_symbol(None)
            .track_symbol(None)
            .thumb_symbol("┃")
            .thumb_style(Style::new().fg(state.theme.muted)),
        track,
        &mut scrollbar_state,
    );
}

fn draw_footer(frame: &mut Frame, area: Rect, state: &AppState) {
    frame.render_widget(
        Paragraph::new(footer_line(&state.status, area.width, &state.theme)),
        area,
    );
}

fn shortcut_footer(theme: &Theme) -> Line<'static> {
    Line::from(vec![
        Span::styled(" Enter ", Style::new().fg(theme.key_fg).bg(theme.accent)),
        Span::raw(" resume  "),
        Span::styled(" Ctrl+Y ", Style::new().fg(theme.key_fg).bg(theme.key_bg)),
        Span::raw(" copy  "),
        Span::styled(" Tab ", Style::new().fg(theme.key_fg).bg(theme.key_bg)),
        Span::raw(" agent  "),
        Span::styled(" Ctrl+P ", Style::new().fg(theme.key_fg).bg(theme.key_bg)),
        Span::raw(" preview  "),
        Span::styled(" F1 ", Style::new().fg(theme.key_fg).bg(theme.key_bg)),
        Span::raw(" help  "),
        Span::styled(" Esc ", Style::new().fg(theme.key_fg).bg(theme.key_bg)),
        Span::raw(" quit"),
    ])
}

fn footer_line(status: &str, width: u16, theme: &Theme) -> Line<'static> {
    let shortcuts = shortcut_footer(theme);
    if status.trim().is_empty() {
        return shortcuts;
    }

    let shortcut_width = line_width(&shortcuts);
    let width = width as usize;
    if width <= shortcut_width + 4 {
        return Line::from(Span::styled(
            truncate(status, width),
            Style::new().fg(theme.warning),
        ));
    }

    let status_width = width.saturating_sub(shortcut_width + 2);
    let status = truncate(status, status_width);
    let mut spans = vec![
        Span::styled(status, Style::new().fg(theme.warning)),
        Span::raw("  "),
    ];
    spans.extend(shortcuts.spans);
    Line::from(spans)
}

fn draw_help_modal(frame: &mut Frame, area: Rect, theme: &Theme, regions: &ClickRegions) {
    regions.add(area, ClickTarget::Dismiss);
    let popup = centered_rect(68, 24, area);
    frame.render_widget(Clear, popup);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(theme.accent))
        .title(" Keyboard shortcuts ");
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    let text = vec![
        Line::styled("Search input", Style::new().bold().fg(theme.accent)),
        Line::raw("  Type                         Edit the search query"),
        Line::raw("  ← / →, Ctrl+B / Ctrl+F      Move the cursor"),
        Line::raw("  Home / End, Ctrl+A / Ctrl+E Move to the start / end"),
        Line::raw("  Backspace / Delete, Ctrl+D  Delete a character"),
        Line::raw("  Ctrl+W / Ctrl+U             Delete word / to start"),
        Line::raw("  Tab / Shift+Tab             Complete / cycle agent"),
        Line::raw(""),
        Line::styled("Results", Style::new().bold().fg(theme.accent)),
        Line::raw("  ↑ / ↓, Ctrl+K / Ctrl+J      Move selection"),
        Line::raw("  Page Up / Page Down         Move by 10 results"),
        Line::raw(""),
        Line::styled("Preview and actions", Style::new().bold().fg(theme.accent)),
        Line::raw("  Enter                        Resume session"),
        Line::raw("  Ctrl+Y                      Copy resume command"),
        Line::raw("  Ctrl+P                      Toggle preview"),
        Line::raw("  Alt++ / Alt+-               Scroll preview"),
        Line::raw("  Mouse wheel                 Scroll under pointer"),
        Line::raw("  Click / double-click        Select / resume session"),
        Line::raw("  Esc / Ctrl+C                Quit"),
        Line::raw(""),
        Line::styled(
            "F1, Esc, or a click closes this help",
            Style::new().fg(theme.muted).italic(),
        ),
    ];
    frame.render_widget(Paragraph::new(text), inner);
}

fn draw_yolo_modal(
    frame: &mut Frame,
    area: Rect,
    modal: &YoloModal,
    hovered: Option<bool>,
    theme: &Theme,
    regions: &ClickRegions,
) {
    let popup = centered_rect(74, 10, area);
    frame.render_widget(Clear, popup);
    regions.add(area, ClickTarget::Dismiss);
    regions.add(popup, ClickTarget::Modal);

    let h_pad = if popup.width >= 30 {
        2
    } else if popup.width >= 10 {
        1
    } else {
        0
    };
    let v_pad = if popup.height >= 10 { 1 } else { 0 };
    let border_color = if modal.selected {
        theme.error
    } else {
        theme.accent
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(border_color))
        .padding(Padding::new(h_pad, h_pad, v_pad, v_pad))
        .title_top(yolo_modal_title(modal, theme))
        .title_bottom(yolo_modal_hints(theme).centered());
    let inner = block.inner(popup);
    frame.render_widget(block, popup);

    if inner.width == 0 || inner.height == 0 {
        return;
    }

    let inner_width = inner.width as usize;
    let session_line = yolo_modal_session_line(&modal.session, inner_width, theme);
    let prompt_line = Line::from(Span::styled(
        truncate(yolo_modal_prompt(modal.action), inner_width),
        Style::new().fg(theme.secondary),
    ));
    let command_line = yolo_modal_command_line(modal, inner_width, theme);
    // The buttons are drawn separately below, so their click areas match
    // what is on screen. Their row stays empty here.
    let buttons_line = Line::raw("");

    let lines = match inner.height {
        0..=1 => vec![buttons_line],
        2 => vec![prompt_line, buttons_line],
        3 => vec![session_line, command_line, buttons_line],
        4 => vec![session_line, prompt_line, command_line, buttons_line],
        5 => vec![
            session_line,
            prompt_line,
            command_line,
            Line::raw(""),
            buttons_line,
        ],
        _ => vec![
            session_line,
            prompt_line,
            Line::raw(""),
            command_line,
            Line::raw(""),
            buttons_line,
        ],
    };
    let buttons_row = Rect::new(inner.x, inner.y + lines.len() as u16 - 1, inner.width, 1);
    frame.render_widget(Paragraph::new(lines), inner);
    draw_yolo_modal_buttons(frame, buttons_row, modal.selected, hovered, theme, regions);
}

/// Draws the No and Yolo buttons centered in `row`, and records each one as a
/// click area.
fn draw_yolo_modal_buttons(
    frame: &mut Frame,
    row: Rect,
    selected: bool,
    hovered: Option<bool>,
    theme: &Theme,
    regions: &ClickRegions,
) {
    let (no, gap, yolo) = yolo_modal_buttons(selected, hovered, row.width as usize, theme);
    let (no_width, gap_width) = (no.width() as u16, gap as u16);
    let total = no_width + gap_width + yolo.width() as u16;
    let mut x = row.x + row.width.saturating_sub(total) / 2;
    for (button, is_yolo) in [(no, false), (yolo, true)] {
        let width = button.width() as u16;
        let area = Rect::new(x, row.y, width, 1).intersection(row);
        frame.render_widget(Paragraph::new(button), area);
        regions.add(area, ClickTarget::YoloButton { yolo: is_yolo });
        x = x.saturating_add(width + gap_width);
    }
}

fn yolo_modal_title(modal: &YoloModal, theme: &Theme) -> Line<'static> {
    let action_title = match modal.action {
        PendingAction::Resume => "Resume session",
        PendingAction::Copy => "Copy command",
    };
    if !modal.selected {
        return Line::from(Span::styled(
            format!(" {action_title} "),
            Style::new().fg(theme.accent).bold(),
        ));
    }
    Line::from(vec![
        Span::styled(
            format!(" {action_title} "),
            Style::new().fg(theme.error).bold(),
        ),
        Span::styled("· ", Style::new().fg(theme.muted)),
        Span::styled("Yolo ", Style::new().fg(theme.error).bold()),
    ])
}

fn yolo_modal_hints(theme: &Theme) -> Line<'static> {
    Line::from(vec![
        Span::styled(" ←/→ ", Style::new().fg(theme.secondary)),
        Span::styled("switch · ", Style::new().fg(theme.muted)),
        Span::styled("Enter", Style::new().fg(theme.secondary)),
        Span::styled(" confirm · ", Style::new().fg(theme.muted)),
        Span::styled("Esc", Style::new().fg(theme.secondary)),
        Span::styled(" cancel ", Style::new().fg(theme.muted)),
    ])
}

fn yolo_modal_session_line(session: &Session, inner_width: usize, theme: &Theme) -> Line<'static> {
    let agent_color = AGENTS
        .get(session.agent.as_str())
        .map(|agent| theme.agent_color(agent))
        .unwrap_or(theme.foreground);
    let badge = agent_badge(&session.agent);
    let title = if session.title.is_empty() {
        session.id.as_str()
    } else {
        session.title.as_str()
    };

    if inner_width > badge.width() + 3 {
        let title_width = inner_width.saturating_sub(badge.width() + 3);
        Line::from(vec![
            Span::styled(badge.to_string(), Style::new().fg(agent_color).bold()),
            Span::styled(" · ", Style::new().fg(theme.muted)),
            Span::styled(
                truncate(title, title_width),
                Style::new().fg(theme.foreground).bold(),
            ),
        ])
    } else {
        Line::from(Span::styled(
            truncate(badge, inner_width),
            Style::new().fg(agent_color).bold(),
        ))
    }
}

fn yolo_modal_command_line(modal: &YoloModal, inner_width: usize, theme: &Theme) -> Line<'static> {
    let normal = &modal.normal_command;
    let yolo = &modal.yolo_command;
    if normal.is_empty() && yolo.is_empty() {
        return Line::raw("");
    }
    let (active, highlight_range) = if modal.selected {
        let prefix_len = normal.iter().zip(yolo).take_while(|(a, b)| a == b).count();
        let suffix_len = normal[prefix_len..]
            .iter()
            .rev()
            .zip(yolo[prefix_len..].iter().rev())
            .take_while(|(a, b)| a == b)
            .count();
        (yolo, prefix_len..yolo.len().saturating_sub(suffix_len))
    } else {
        (normal, 0..0)
    };

    let mut spans = vec![Span::styled(" $ ", Style::new().fg(theme.muted))];
    for (idx, part) in active.iter().enumerate() {
        if idx > 0 {
            spans.push(Span::styled(" ", Style::new().fg(theme.secondary)));
        }
        let style = if highlight_range.contains(&idx) {
            Style::new().fg(theme.error).bold()
        } else if idx == 0 {
            Style::new().fg(theme.foreground).bold()
        } else {
            Style::new().fg(theme.secondary)
        };
        spans.push(Span::styled(shell_quote(part), style));
    }

    style_command_bar(spans, inner_width, theme)
}

fn style_command_bar(
    spans: Vec<Span<'static>>,
    inner_width: usize,
    theme: &Theme,
) -> Line<'static> {
    let bg = theme.filter_selected_bg;
    let total_width: usize = spans.iter().map(|span| span.content.as_ref().width()).sum();
    let content_budget = if inner_width >= 2 {
        inner_width - 1
    } else {
        inner_width
    };

    let mut out = Vec::new();
    let mut used = 0usize;

    if total_width <= content_budget {
        for span in spans {
            used += span.content.as_ref().width();
            out.push(Span::styled(span.content, span.style.bg(bg)));
        }
    } else {
        let keep = if content_budget >= 3 {
            content_budget - 3
        } else {
            content_budget
        };
        for span in spans {
            if used >= keep {
                break;
            }
            let mut text = String::new();
            for ch in span.content.as_ref().chars() {
                let ch_width = ch.width().unwrap_or(0);
                if used + ch_width > keep {
                    break;
                }
                text.push(ch);
                used += ch_width;
            }
            let truncated = text.len() < span.content.as_ref().len();
            if !text.is_empty() {
                out.push(Span::styled(text, span.style.bg(bg)));
            }
            if truncated {
                break;
            }
        }
        if content_budget >= 3 {
            out.push(Span::styled("...", Style::new().fg(theme.muted).bg(bg)));
            used += 3;
        }
    }

    if used < inner_width {
        out.push(Span::styled(
            " ".repeat(inner_width - used),
            Style::new().bg(bg),
        ));
    }

    Line::from(out)
}

fn yolo_modal_prompt(action: PendingAction) -> &'static str {
    match action {
        PendingAction::Resume => "Resume with auto-approve / skip-permissions flags?",
        PendingAction::Copy => "Copy command with auto-approve / skip-permissions flags?",
    }
}

/// The No button, the width of the gap after it, and the Yolo button.
/// `hovered` names the button under the pointer: `Some(true)` for Yolo.
fn yolo_modal_buttons(
    selected: bool,
    hovered: Option<bool>,
    inner_width: usize,
    theme: &Theme,
) -> (Line<'static>, usize, Line<'static>) {
    let accent_selected_fg = if theme.is_light {
        Color::White
    } else {
        theme.key_fg
    };
    let (no_label_style, no_hint_style) = if !selected {
        (
            Style::new().fg(accent_selected_fg).bg(theme.accent).bold(),
            Style::new().fg(accent_selected_fg).bg(theme.accent),
        )
    } else {
        (
            Style::new()
                .fg(theme.secondary)
                .bg(theme.filter_selected_bg),
            Style::new().fg(theme.muted).bg(theme.filter_selected_bg),
        )
    };
    let (yolo_label_style, yolo_hint_style) = if selected {
        (
            Style::new().fg(Color::White).bg(theme.error).bold(),
            Style::new().fg(Color::White).bg(theme.error),
        )
    } else {
        (
            Style::new()
                .fg(theme.secondary)
                .bg(theme.filter_selected_bg),
            Style::new().fg(theme.muted).bg(theme.filter_selected_bg),
        )
    };
    // The pointer over a button that is not selected brightens its label.
    let hover = |style: Style, yolo: bool| {
        if hovered == Some(yolo) && selected != yolo {
            style.fg(theme.foreground).bold()
        } else {
            style
        }
    };
    let no_label_style = hover(no_label_style, false);
    let yolo_label_style = hover(yolo_label_style, true);

    let (no_prefix, no_suffix, gap, yolo_prefix, yolo_suffix) = if inner_width >= 27 {
        ("   No ", "(n)   ", "   ", "  Yolo ", "(y)  ")
    } else if inner_width >= 19 {
        (" No ", "(n) ", " ", " Yolo ", "(y) ")
    } else {
        (" No", " ", " ", " Yolo", " ")
    };

    (
        Line::from(vec![
            Span::styled(no_prefix, no_label_style),
            Span::styled(no_suffix, no_hint_style),
        ]),
        gap.width(),
        Line::from(vec![
            Span::styled(yolo_prefix, yolo_label_style),
            Span::styled(yolo_suffix, yolo_hint_style),
        ]),
    )
}

fn centered_rect(width: u16, height: u16, area: Rect) -> Rect {
    let horizontal = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Length(area.width.saturating_sub(width) / 2),
            Constraint::Length(width.min(area.width)),
            Constraint::Min(0),
        ])
        .split(area);
    let vertical = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(area.height.saturating_sub(height) / 2),
            Constraint::Length(height.min(area.height)),
            Constraint::Min(0),
        ])
        .split(horizontal[1]);
    vertical[1]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filter_tabs(active: Option<usize>) -> Vec<AgentFilterTab<'static>> {
        [
            "claude", "codex", "copilot", "crush", "opencode", "vibe", "vscode",
        ]
        .into_iter()
        .enumerate()
        .map(|(index, label)| AgentFilterTab {
            label,
            count: 124,
            has_icon: true,
            active: active == Some(index),
        })
        .collect()
    }

    fn filter_layout_width(
        tabs: &[AgentFilterTab<'_>],
        show_counts: bool,
        show_icons: bool,
        show_labels: bool,
    ) -> u16 {
        filter_tab_width("All", None, false)
            + tabs
                .iter()
                .map(|tab| {
                    filter_tab_width(
                        filter_tab_label(tab, show_icons, show_labels),
                        show_counts.then_some(tab.count),
                        show_icons && tab.has_icon,
                    )
                })
                .sum::<u16>()
    }

    #[test]
    fn filter_layout_drops_counts_before_icons() {
        let tabs = filter_tabs(None);
        let icons_only_width = filter_layout_width(&tabs, false, true, true);
        let layout = plan_filter_layout(icons_only_width, &tabs, true);

        assert!(!layout.show_counts);
        assert!(layout.show_icons);
        assert!(layout.show_labels);
        assert_eq!(layout.visible_agents, 0..tabs.len());
    }

    #[test]
    fn filter_layout_drops_icons_after_counts() {
        let tabs = filter_tabs(None);
        let labels_only_width = filter_layout_width(&tabs, false, false, true);
        let layout = plan_filter_layout(labels_only_width, &tabs, true);

        assert!(!layout.show_counts);
        assert!(!layout.show_icons);
        assert!(layout.show_labels);
        assert_eq!(layout.visible_agents, 0..tabs.len());
    }

    #[test]
    fn filter_layout_uses_icon_only_tabs_as_the_last_full_bar_stage() {
        let tabs = filter_tabs(None);
        let icon_only_width = filter_layout_width(&tabs, false, true, false);
        let layout = plan_filter_layout(icon_only_width, &tabs, true);

        assert!(!layout.show_counts);
        assert!(layout.show_icons);
        assert!(!layout.show_labels);
        assert_eq!(layout.visible_agents, 0..tabs.len());
    }

    #[test]
    fn filter_layout_keeps_active_agent_visible_when_tabs_overflow() {
        let tabs = filter_tabs(Some(6));
        let width =
            filter_tab_width("All", None, false) + filter_tab_width(tabs[6].label, None, false);
        let layout = plan_filter_layout(width, &tabs, false);

        assert!(layout.show_all);
        assert!(layout.show_icons);
        assert!(!layout.show_labels);
        assert!(layout.visible_agents.contains(&6));
        assert!(!layout.visible_agents.contains(&0));
    }

    #[test]
    fn filter_layout_prioritizes_active_agent_in_extreme_widths() {
        let tabs = filter_tabs(Some(6));
        let width = filter_tab_width(tabs[6].label, None, false);
        let layout = plan_filter_layout(width, &tabs, false);

        assert!(!layout.show_all);
        assert!(layout.show_icons);
        assert!(!layout.show_labels);
        assert_eq!(layout.visible_agents, 6..7);
    }

    #[test]
    fn agent_filter_counts_are_compact_and_zero_is_hidden() {
        assert_eq!(count_suffix(Some(124)), " · 124");
        assert_eq!(count_suffix(Some(1_249)), " · 1.2k");
        assert_eq!(count_suffix(Some(15_200)), " · 15k");
        assert_eq!(count_suffix(Some(0)), "");
    }

    #[test]
    fn result_rows_use_short_agent_badges() {
        assert_eq!(AGENTS["antigravity"].badge, "agy");
        assert_eq!(agent_badge("antigravity"), "agy");
        assert_eq!(agent_badge("copilot-cli"), "copilot");
        assert_eq!(agent_badge("copilot-vscode"), "vscode");
        assert_eq!(agent_badge("unknown-agent"), "unknown-agent");
    }

    #[test]
    fn narrow_results_reserve_room_for_the_longest_agent_badge() {
        let columns = result_columns(60);

        assert_eq!(columns.agent_w, 13);
        assert_eq!(columns.agent_w - 5, "opencode".width() as u16);
    }

    #[test]
    fn footer_renders_status_when_present() {
        let line = footer_line("copied: codex resume abc", 120, &Theme::dark());
        let rendered = line
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect::<String>();

        assert!(rendered.contains("copied: codex resume abc"));
        assert!(rendered.contains("Enter"));
        assert!(rendered.contains("F1"));
    }

    #[test]
    fn footer_prefers_status_on_narrow_width() {
        let line = footer_line(
            "clipboard unavailable: codex resume abc",
            18,
            &Theme::dark(),
        );
        let rendered = line
            .spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect::<String>();

        assert!(rendered.starts_with("clipboard"));
        assert!(!rendered.contains("Enter"));
    }

    #[test]
    fn yolo_modal_prompt_matches_pending_action() {
        assert_eq!(
            yolo_modal_prompt(PendingAction::Resume),
            "Resume with auto-approve / skip-permissions flags?"
        );
        assert_eq!(
            yolo_modal_prompt(PendingAction::Copy),
            "Copy command with auto-approve / skip-permissions flags?"
        );
    }

    fn render_yolo_modal_buffer(
        width: u16,
        height: u16,
        modal: &YoloModal,
        theme: &Theme,
    ) -> ratatui::buffer::Buffer {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| {
                draw_yolo_modal(
                    frame,
                    frame.area(),
                    modal,
                    None,
                    theme,
                    &ClickRegions::default(),
                );
            })
            .unwrap();
        terminal.backend().buffer().clone()
    }

    fn buffer_text(buffer: &ratatui::buffer::Buffer) -> String {
        (0..buffer.area.height)
            .map(|y| {
                (0..buffer.area.width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn buffer_row(buffer: &ratatui::buffer::Buffer, y: u16) -> String {
        (0..buffer.area.width)
            .map(|x| buffer[(x, y)].symbol())
            .collect()
    }

    fn find_substring_in_buffer(
        buffer: &ratatui::buffer::Buffer,
        needle: &str,
    ) -> Option<(u16, u16)> {
        for y in 0..buffer.area.height {
            let row = buffer_row(buffer, y);
            if let Some(byte_idx) = row.find(needle) {
                let x = row[..byte_idx].width() as u16;
                return Some((x, y));
            }
        }
        None
    }

    fn test_modal(agent: &str, id: &str, action: PendingAction, selected: bool) -> YoloModal {
        use chrono::Local;

        use crate::adapters::adapter_for;

        let session = Session::new(
            id,
            agent,
            "Refactor authentication flow",
            "/tmp/repo",
            Local::now(),
            "hello",
            2,
        );
        let adapter = adapter_for(agent).expect("known test adapter");
        let normal_command = adapter.resume_command(&session, false);
        let yolo_command = adapter.resume_command(&session, true);
        YoloModal {
            action,
            session,
            normal_command,
            yolo_command,
            selected,
        }
    }

    fn test_agy_modal(action: PendingAction, selected: bool) -> YoloModal {
        test_modal("antigravity", "conv-123", action, selected)
    }

    #[test]
    fn yolo_modal_renders_session_command_and_unclipped_prompt_for_normal_selection() {
        let theme = Theme::dark();
        let modal = test_agy_modal(PendingAction::Resume, false);
        let buffer = render_yolo_modal_buffer(80, 24, &modal, &theme);
        let rendered = buffer_text(&buffer);

        assert!(rendered.contains("Resume session"));
        assert!(rendered.contains("agy"));
        assert!(rendered.contains("Refactor authentication flow"));
        assert!(rendered.contains("Resume with auto-approve / skip-permissions flags?"));
        assert!(rendered.contains("$ agy --conversation conv-123"));
        assert!(rendered.contains("No (n)"));
        assert!(rendered.contains("Yolo (y)"));
        assert!(rendered.contains("Enter confirm"));
        assert!(rendered.contains("Esc cancel"));
        assert!(!rendered.contains("--dangerously-skip-permissions"));

        let popup = centered_rect(74, 10, Rect::new(0, 0, 80, 24));
        assert_eq!(buffer[(popup.x, popup.y)].fg, theme.accent);
    }

    #[test]
    fn yolo_modal_highlights_yolo_flag_and_error_border_when_selected() {
        let theme = Theme::dark();
        let modal = test_agy_modal(PendingAction::Resume, true);
        let buffer = render_yolo_modal_buffer(80, 24, &modal, &theme);
        let popup = centered_rect(74, 10, Rect::new(0, 0, 80, 24));

        assert!(buffer_row(&buffer, popup.y).contains("Yolo"));
        assert_eq!(buffer[(popup.x, popup.y)].fg, theme.error);

        let (x, y) = find_substring_in_buffer(&buffer, "--dangerously-skip-permissions")
            .expect("expected yolo flag in command preview");
        let cell = &buffer[(x, y)];
        assert_eq!(cell.fg, theme.error);
        assert!(cell.modifier.contains(Modifier::BOLD));

        let (bx, by) = find_substring_in_buffer(&buffer, "Yolo (y)").expect("expected Yolo button");
        assert_eq!(buffer[(bx, by)].fg, Color::White);
        assert_eq!(buffer[(bx, by)].bg, theme.error);
    }

    #[test]
    fn yolo_modal_copy_action_uses_copy_title_and_prompt() {
        let theme = Theme::dark();
        let modal = test_agy_modal(PendingAction::Copy, false);
        let buffer = render_yolo_modal_buffer(80, 24, &modal, &theme);
        let rendered = buffer_text(&buffer);

        assert!(rendered.contains("Copy command"));
        assert!(rendered.contains("Copy command with auto-approve / skip-permissions flags?"));
    }

    #[test]
    fn yolo_modal_truncates_long_commands_while_keeping_yolo_flag_visible() {
        let theme = Theme::dark();
        let modal = test_modal(
            "codex",
            "0195c1e2-8f6b-7b40-9e3c-4f2a1d8b6c7e",
            PendingAction::Resume,
            true,
        );
        let buffer = render_yolo_modal_buffer(80, 24, &modal, &theme);
        let rendered = buffer_text(&buffer);

        assert!(rendered.contains("--dangerously-bypass-approvals-and-sandbox"));
        assert!(rendered.contains("resume"));
        assert!(rendered.contains("..."));
    }

    #[test]
    fn yolo_modal_keeps_buttons_visible_on_short_and_narrow_viewports() {
        let theme = Theme::light();
        let modal = test_agy_modal(PendingAction::Resume, false);

        let short = render_yolo_modal_buffer(80, 6, &modal, &theme);
        let short_rendered = buffer_text(&short);
        assert!(short_rendered.contains("No (n)"));
        assert!(short_rendered.contains("Yolo (y)"));

        let narrow = render_yolo_modal_buffer(24, 10, &modal, &theme);
        let narrow_rendered = buffer_text(&narrow);
        assert!(narrow_rendered.contains("No (n)"));
        assert!(narrow_rendered.contains("Yolo (y)"));

        let tiny = render_yolo_modal_buffer(14, 5, &modal, &theme);
        let tiny_rendered = buffer_text(&tiny);
        assert!(tiny_rendered.contains("No"));
        assert!(tiny_rendered.contains("Yolo"));

        let normal = render_yolo_modal_buffer(80, 24, &modal, &theme);
        let (x, y) = find_substring_in_buffer(&normal, "No (n)").expect("expected No button");
        assert_eq!(normal[(x, y)].fg, Color::White);
        assert_eq!(normal[(x, y)].bg, theme.accent);

        let yolo_modal = test_agy_modal(PendingAction::Resume, true);
        let yolo_light = render_yolo_modal_buffer(80, 24, &yolo_modal, &theme);
        let (yx, yy) =
            find_substring_in_buffer(&yolo_light, "Yolo (y)").expect("expected Yolo button");
        assert_eq!(yolo_light[(yx, yy)].fg, Color::White);
        assert_eq!(yolo_light[(yx, yy)].bg, theme.error);
        assert_ne!(theme.accent, theme.error);
    }

    #[test]
    fn search_input_view_keeps_end_cursor_visible() {
        let (visible, cursor) = search_input_view("0123456789abcdef", 16, 6);

        assert_eq!(visible, "bcdef");
        assert_eq!(cursor, 5);
    }

    #[test]
    fn search_input_view_keeps_middle_cursor_visible() {
        let (visible, cursor) = search_input_view("0123456789abcdef", 10, 6);

        assert_eq!(visible, "56789a");
        assert_eq!(cursor, 5);
    }
}
