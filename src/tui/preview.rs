use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};

use crate::config::AGENTS;
use crate::model::Session;

use super::theme::Theme;

pub(super) fn render_preview_lines(
    session: &Session,
    query: &str,
    newest_first: bool,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let snippet = preview_snippet(session, query, newest_first);
    let agent = AGENTS.get(session.agent.as_str());
    let agent_label = agent.map(|agent| agent.badge).unwrap_or(&session.agent);
    let agent_color = agent
        .map(|agent| theme.agent_color(agent))
        .unwrap_or(theme.foreground);
    let terms = preview_terms(query);

    let mut lines = Vec::new();
    for message in snippet.split("\n\n") {
        if message.trim().is_empty() {
            continue;
        }
        if !lines.is_empty() {
            lines.push(Line::raw(""));
        }
        render_preview_message(&mut lines, message, agent_label, agent_color, &terms, theme);
    }
    lines
}

const PREVIEW_CHARS: usize = 6_000;
const MATCH_CONTEXT_CHARS: usize = 220;
const MATCH_WINDOW_CHARS: usize = 5_000;

/// Selects the part of the conversation to preview. Oldest first shows the
/// start of the session, or the text after the first query match. Newest
/// first shows the end, or the text before the last match, with the messages
/// in reverse order.
fn preview_snippet(session: &Session, query: &str, newest_first: bool) -> String {
    let content = session.content.as_str();
    let len = content.len();
    let (start, end) = match query_match(content, &preview_terms(query), newest_first) {
        Some((pos, term_len)) if newest_first => (
            chars_before(content, pos, MATCH_WINDOW_CHARS),
            chars_after(content, pos + term_len, MATCH_CONTEXT_CHARS),
        ),
        Some((pos, _)) => (
            chars_before(content, pos, MATCH_CONTEXT_CHARS),
            chars_after(content, pos, MATCH_WINDOW_CHARS),
        ),
        None if newest_first => (chars_before(content, len, PREVIEW_CHARS), len),
        None => (0, chars_after(content, 0, PREVIEW_CHARS)),
    };
    let window = &content[start..end];

    if !newest_first {
        let mut snippet = String::new();
        if start > 0 {
            snippet.push_str("...\n");
        }
        snippet.push_str(window);
        if end < len {
            snippet.push_str("\n...");
        }
        return snippet;
    }

    // Markers stay separate paragraphs so they do not hide the role prefix of
    // the message next to them.
    let mut parts = Vec::new();
    if end < len {
        parts.push("...");
    }
    parts.extend(messages(window).into_iter().rev());
    if start > 0 {
        parts.push("...");
    }
    parts.join("\n\n")
}

/// Returns the byte position and length of the first query match, or of the
/// last match when the preview shows newest messages first.
fn query_match(content: &str, terms: &[String], newest_first: bool) -> Option<(usize, usize)> {
    if terms.is_empty() {
        return None;
    }
    let content_lc = content.to_ascii_lowercase();
    let matches = terms.iter().filter_map(|term| {
        let pos = if newest_first {
            content_lc.rfind(term.as_str())
        } else {
            content_lc.find(term.as_str())
        };
        pos.map(|pos| (pos, term.len()))
    });
    if newest_first {
        matches.max_by_key(|(pos, _)| *pos)
    } else {
        matches.min_by_key(|(pos, _)| *pos)
    }
}

fn chars_before(text: &str, pos: usize, count: usize) -> usize {
    text[..pos]
        .char_indices()
        .rev()
        .nth(count.saturating_sub(1))
        .map_or(0, |(idx, _)| idx)
}

fn chars_after(text: &str, pos: usize, count: usize) -> usize {
    text[pos..]
        .char_indices()
        .nth(count)
        .map_or(text.len(), |(idx, _)| pos + idx)
}

/// Splits conversation text into messages. Adapters join messages with blank
/// lines and prefix only a message's first line with its role, so a paragraph
/// without a role prefix continues the previous message. A user prompt always
/// starts a message; an indented paragraph inside an open code fence does not.
fn messages(text: &str) -> Vec<&str> {
    let mut messages = Vec::new();
    let mut message_start = 0;
    let mut paragraph_start = 0;
    let mut in_code = false;
    for paragraph in text.split("\n\n") {
        let starts_message = match preview_role(paragraph) {
            PreviewRole::User => true,
            PreviewRole::Assistant => !in_code,
            PreviewRole::Other => false,
        };
        if starts_message {
            if paragraph_start > message_start {
                messages.push(&text[message_start..paragraph_start - 2]);
            }
            message_start = paragraph_start;
            in_code = false;
        }
        let fences = paragraph
            .lines()
            .filter(|line| code_fence_language(line).is_some())
            .count();
        in_code ^= fences % 2 == 1;
        paragraph_start += paragraph.len() + 2;
    }
    messages.push(&text[message_start..]);
    messages
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PreviewRole {
    User,
    Assistant,
    Other,
}

fn render_preview_message(
    out: &mut Vec<Line<'static>>,
    message: &str,
    agent_label: &str,
    agent_color: Color,
    terms: &[String],
    theme: &Theme,
) {
    let role = preview_role(message);
    let mut in_code = false;
    let mut code_language = String::new();
    let mut first_content_line = true;

    for raw_line in message.lines() {
        let line = strip_role_prefix(raw_line, role);
        if let Some(language) = code_fence_language(line) {
            out.push(render_code_fence_line(
                language,
                role,
                agent_label,
                agent_color,
                first_content_line,
                theme,
            ));
            if in_code {
                in_code = false;
                code_language.clear();
            } else {
                in_code = true;
                code_language = language.to_ascii_lowercase();
            }
            first_content_line = false;
            continue;
        }

        if in_code {
            out.push(render_code_line(line, &code_language, terms, theme));
            continue;
        }

        match role {
            PreviewRole::User => {
                out.push(render_user_line(line, terms, first_content_line, theme));
            }
            PreviewRole::Assistant => out.push(render_agent_line(
                line,
                terms,
                agent_label,
                agent_color,
                first_content_line,
                theme,
            )),
            PreviewRole::Other => out.push(render_plain_preview_line(line, terms, theme)),
        }
        first_content_line = false;
    }
}

fn preview_role(message: &str) -> PreviewRole {
    let trimmed = message.trim_start();
    if trimmed.starts_with("» ") {
        PreviewRole::User
    } else if message.starts_with("  ") {
        PreviewRole::Assistant
    } else {
        PreviewRole::Other
    }
}

fn strip_role_prefix(line: &str, role: PreviewRole) -> &str {
    match role {
        PreviewRole::User => line.strip_prefix("» ").unwrap_or(line),
        PreviewRole::Assistant => line.strip_prefix("  ").unwrap_or(line),
        PreviewRole::Other => line,
    }
}

fn code_fence_language(line: &str) -> Option<&str> {
    line.trim_start()
        .strip_prefix("```")
        .map(str::trim)
        .map(|language| language.split_whitespace().next().unwrap_or_default())
}

fn render_user_line(line: &str, terms: &[String], first: bool, theme: &Theme) -> Line<'static> {
    let mut spans = Vec::new();
    if first {
        spans.push(Span::styled(
            "» ".to_string(),
            Style::new().fg(theme.user_accent).bold(),
        ));
    } else {
        spans.push(Span::styled("  ".to_string(), Style::new().fg(theme.muted)));
    }
    spans.extend(highlight_spans(
        vec![Span::styled(
            line.to_string(),
            Style::new().fg(theme.user_text).bold(),
        )],
        terms,
        theme,
    ));
    Line::from(spans)
}

fn render_agent_line(
    line: &str,
    terms: &[String],
    agent_label: &str,
    agent_color: Color,
    first: bool,
    theme: &Theme,
) -> Line<'static> {
    let mut spans = Vec::new();
    if first {
        spans.push(Span::styled(
            format!("{agent_label} "),
            Style::new().fg(agent_color).bold(),
        ));
    } else {
        spans.push(Span::styled("  ".to_string(), Style::new().fg(theme.muted)));
    }
    spans.extend(highlight_spans(
        vec![Span::styled(
            line.to_string(),
            Style::new().fg(theme.assistant_text),
        )],
        terms,
        theme,
    ));
    Line::from(spans)
}

fn render_plain_preview_line(line: &str, terms: &[String], theme: &Theme) -> Line<'static> {
    let style = if line.starts_with("...") {
        Style::new().fg(theme.muted).italic()
    } else {
        Style::new().fg(theme.secondary)
    };
    Line::from(highlight_spans(
        vec![Span::styled(line.to_string(), style)],
        terms,
        theme,
    ))
}

fn render_code_fence_line(
    language: &str,
    role: PreviewRole,
    agent_label: &str,
    agent_color: Color,
    first: bool,
    theme: &Theme,
) -> Line<'static> {
    let mut spans = Vec::new();
    if role == PreviewRole::Assistant && first {
        spans.push(Span::styled(
            format!("{agent_label} "),
            Style::new().fg(agent_color).bold(),
        ));
    } else {
        spans.push(Span::styled("  ".to_string(), Style::new().fg(theme.muted)));
    }
    spans.push(Span::styled(
        "```".to_string(),
        Style::new().fg(theme.muted).italic(),
    ));
    if !language.is_empty() {
        spans.push(Span::styled(
            language.to_string(),
            Style::new().fg(theme.code_keyword).italic(),
        ));
    }
    Line::from(spans)
}

fn render_code_line(line: &str, language: &str, terms: &[String], theme: &Theme) -> Line<'static> {
    let mut spans = vec![Span::styled(
        "    ".to_string(),
        Style::new().fg(theme.muted),
    )];
    spans.extend(highlight_spans(
        code_spans(line, language, theme),
        terms,
        theme,
    ));
    Line::from(spans)
}

fn code_spans(line: &str, language: &str, theme: &Theme) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    let mut idx = 0usize;
    while idx < line.len() {
        let rest = &line[idx..];
        if rest.starts_with("//") || (hash_comments(language) && rest.starts_with('#')) {
            spans.push(Span::styled(
                rest.to_string(),
                Style::new().fg(theme.code_comment).italic(),
            ));
            break;
        }

        let Some(ch) = rest.chars().next() else {
            break;
        };
        if matches!(ch, '"' | '\'' | '`') {
            let end = string_end(rest, ch);
            spans.push(Span::styled(
                rest[..end].to_string(),
                Style::new().fg(theme.code_string),
            ));
            idx += end;
        } else if ch.is_ascii_digit() {
            let end = take_while_len(rest, |ch| {
                ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_')
            });
            spans.push(Span::styled(
                rest[..end].to_string(),
                Style::new().fg(theme.code_literal),
            ));
            idx += end;
        } else if ch == '_' || ch.is_ascii_alphabetic() {
            let end = take_while_len(rest, |ch| ch == '_' || ch.is_ascii_alphanumeric());
            let word = &rest[..end];
            spans.push(Span::styled(word.to_string(), code_word_style(word, theme)));
            idx += end;
        } else {
            let len = ch.len_utf8();
            let style = if ch.is_whitespace() {
                Style::new()
            } else {
                Style::new().fg(theme.code_punctuation)
            };
            spans.push(Span::styled(ch.to_string(), style));
            idx += len;
        }
    }
    spans
}

fn hash_comments(language: &str) -> bool {
    matches!(
        language,
        "bash"
            | "fish"
            | "py"
            | "python"
            | "rb"
            | "ruby"
            | "sh"
            | "shell"
            | "toml"
            | "yaml"
            | "yml"
            | "zsh"
    )
}

fn code_word_style(word: &str, theme: &Theme) -> Style {
    if is_code_keyword(word) {
        Style::new().fg(theme.code_keyword).bold()
    } else if matches!(
        word,
        "true" | "false" | "null" | "None" | "Some" | "Ok" | "Err" | "True" | "False"
    ) {
        Style::new().fg(theme.code_literal)
    } else {
        Style::new().fg(theme.code_text)
    }
}

fn is_code_keyword(word: &str) -> bool {
    matches!(
        word,
        "as" | "async"
            | "await"
            | "break"
            | "case"
            | "catch"
            | "class"
            | "const"
            | "continue"
            | "def"
            | "do"
            | "else"
            | "enum"
            | "except"
            | "export"
            | "finally"
            | "fn"
            | "for"
            | "from"
            | "function"
            | "if"
            | "impl"
            | "import"
            | "in"
            | "interface"
            | "let"
            | "loop"
            | "match"
            | "mod"
            | "move"
            | "mut"
            | "pub"
            | "return"
            | "self"
            | "static"
            | "struct"
            | "then"
            | "trait"
            | "try"
            | "type"
            | "use"
            | "var"
            | "where"
            | "while"
            | "with"
            | "yield"
    )
}

fn string_end(value: &str, quote: char) -> usize {
    let mut escaped = false;
    for (idx, ch) in value.char_indices().skip(1) {
        if escaped {
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == quote {
            return idx + ch.len_utf8();
        }
    }
    value.len()
}

fn take_while_len(value: &str, mut predicate: impl FnMut(char) -> bool) -> usize {
    value
        .char_indices()
        .find_map(|(idx, ch)| (!predicate(ch)).then_some(idx))
        .unwrap_or(value.len())
}

fn highlight_spans(
    spans: Vec<Span<'static>>,
    terms: &[String],
    theme: &Theme,
) -> Vec<Span<'static>> {
    if terms.is_empty() {
        return spans;
    }

    let mut highlighted = Vec::new();
    for span in spans {
        let text = span.content.into_owned();
        let lower = text.to_ascii_lowercase();
        let mut idx = 0usize;
        while idx < text.len() {
            let next = terms
                .iter()
                .filter(|term| !term.is_empty())
                .filter_map(|term| lower[idx..].find(term).map(|pos| (idx + pos, term.len())))
                .min_by_key(|(pos, _)| *pos);
            let Some((hit, len)) = next else {
                highlighted.push(Span::styled(text[idx..].to_string(), span.style));
                break;
            };
            if hit > idx {
                highlighted.push(Span::styled(text[idx..hit].to_string(), span.style));
            }
            let end = (hit + len).min(text.len());
            highlighted.push(Span::styled(
                text[hit..end].to_string(),
                Style::new().fg(theme.match_fg).bg(theme.match_bg).bold(),
            ));
            idx = end;
        }
    }
    highlighted
}

fn preview_terms(query: &str) -> Vec<String> {
    query
        .split_whitespace()
        .filter(|term| !is_search_filter_token(term))
        .map(|term| term.to_ascii_lowercase())
        .filter(|term| !term.is_empty())
        .collect()
}

fn is_search_filter_token(token: &str) -> bool {
    let token = token.strip_prefix('-').unwrap_or(token);
    ["agent:", "dir:", "date:"]
        .iter()
        .any(|prefix| token.starts_with(prefix))
}

#[cfg(test)]
mod tests {
    use chrono::Local;
    use ratatui::style::Modifier;

    use super::*;

    fn session_with_content(content: &str) -> Session {
        Session::new(
            "session",
            "codex",
            "Preview test",
            "/tmp/fast-resume",
            Local::now(),
            content,
            2,
        )
    }

    fn rendered_text(lines: &[Line<'_>]) -> String {
        lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn preview_lines_render_roles_and_code_blocks() {
        let session = session_with_content(
            "» show rust\n\n  ```rust\n#[derive(Debug)]\nfn main() {\n    let answer = 42;\n}\n```\nLooks good",
        );

        let theme = Theme::dark();
        let lines = render_preview_lines(&session, "", false, &theme);
        let rendered = rendered_text(&lines);

        assert!(rendered.contains("» show rust"));
        assert!(rendered.contains("codex ```rust"));
        assert!(rendered.contains("    fn main()"));
        assert!(rendered.contains("  Looks good"));

        let keyword = lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .find(|span| span.content.as_ref() == "fn")
            .expect("code keyword is highlighted");
        assert_eq!(keyword.style.fg, Some(theme.code_keyword));
        assert!(keyword.style.add_modifier.contains(Modifier::BOLD));

        let hash = lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .find(|span| span.content.as_ref() == "#")
            .expect("rust attributes are not comments");
        assert_eq!(hash.style.fg, Some(theme.code_punctuation));
    }

    #[test]
    fn preview_highlights_matches_inside_code_but_ignores_filter_tokens() {
        let session = session_with_content("» inspect\n\n  ```rust\nfn main() {}\n```");

        let theme = Theme::dark();
        let lines = render_preview_lines(&session, "agent:codex main", false, &theme);

        let highlighted = lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .find(|span| span.content.as_ref() == "main")
            .expect("query term is highlighted in code");
        assert_eq!(highlighted.style.bg, Some(theme.match_bg));

        assert!(
            lines
                .iter()
                .flat_map(|line| line.spans.iter())
                .all(|span| span.content.as_ref() != "agent:codex")
        );
    }

    #[test]
    fn light_preview_uses_terminal_foreground_for_assistant_text() {
        let session = session_with_content("  readable assistant response");
        let theme = Theme::light();

        let lines = render_preview_lines(&session, "", false, &theme);
        let response = lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .find(|span| span.content.as_ref() == "readable assistant response")
            .expect("assistant response is rendered");

        assert_eq!(response.style.fg, Some(Color::Reset));
    }

    fn assert_in_order(rendered: &str, parts: &[&str]) {
        let positions: Vec<_> = parts
            .iter()
            .map(|part| {
                rendered
                    .find(part)
                    .unwrap_or_else(|| panic!("{part:?} missing from:\n{rendered}"))
            })
            .collect();
        assert!(
            positions.is_sorted(),
            "expected {parts:?} in order in:\n{rendered}"
        );
    }

    #[test]
    fn newest_first_reverses_messages_but_keeps_each_message_intact() {
        let session = session_with_content(
            "» first question\n\n  first answer\n\nsecond paragraph\n\n» second question\n\n  ```python\ndef run():\n\n    return 1\n```",
        );
        let theme = Theme::dark();

        let rendered = rendered_text(&render_preview_lines(&session, "", true, &theme));

        assert_in_order(
            &rendered,
            &[
                "def run():",
                "return 1",
                "second question",
                "first answer",
                "second paragraph",
                "first question",
            ],
        );
        assert!(rendered.starts_with("codex ```python"));
        assert!(!rendered.contains("..."));
    }

    #[test]
    fn newest_first_shows_the_end_of_long_sessions() {
        let filler = vec!["  filler reply"; 600].join("\n\n");
        let session = session_with_content(&format!(
            "» oldest prompt\n\n{filler}\n\n» latest prompt\n\n  latest reply"
        ));
        let theme = Theme::dark();

        let oldest = rendered_text(&render_preview_lines(&session, "", false, &theme));
        assert!(oldest.starts_with("» oldest prompt"));
        assert!(!oldest.contains("latest reply"));

        let newest = rendered_text(&render_preview_lines(&session, "", true, &theme));
        assert_in_order(&newest, &["latest reply", "latest prompt", "filler reply"]);
        assert!(newest.starts_with("codex latest reply"));
        assert!(newest.ends_with("..."));
        assert!(!newest.contains("oldest prompt"));
    }

    #[test]
    fn newest_first_query_preview_anchors_on_the_last_match() {
        let filler = vec!["  filler reply"; 600].join("\n\n");
        let session = session_with_content(&format!(
            "» early needle\n\n{filler}\n\n» late needle\n\n  done"
        ));
        let theme = Theme::dark();

        let oldest = rendered_text(&render_preview_lines(&session, "needle", false, &theme));
        assert!(oldest.contains("early needle"));
        assert!(!oldest.contains("late needle"));

        let newest = rendered_text(&render_preview_lines(&session, "needle", true, &theme));
        assert_in_order(&newest, &["done", "late needle", "filler reply"]);
        assert!(!newest.contains("early needle"));
    }
}
