use std::io;

use anyhow::Result;
use arboard::Clipboard;
use crossterm::clipboard::CopyToClipboard;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use crossterm::execute;

use crate::adapters::adapter_for;

use super::TuiExit;
use super::state::{AppState, PENDING_SEARCH_STATUS, PendingAction, YoloModal};
use super::text::{shell_join, shell_quote};

pub(super) fn handle_key(state: &mut AppState, key: KeyEvent) -> Result<Option<TuiExit>> {
    if state.show_help {
        if matches!(key.code, KeyCode::F(1) | KeyCode::Esc) {
            state.show_help = false;
        }
        return Ok(None);
    }
    if key.code == KeyCode::F(1) {
        state.show_help = true;
        return Ok(None);
    }
    if state.modal.is_some() {
        return handle_modal_key(state, key);
    }

    match (key.code, key.modifiers) {
        (KeyCode::Char('a'), KeyModifiers::CONTROL) => state.cursor = 0,
        (KeyCode::Char('b'), KeyModifiers::CONTROL) => {
            state.cursor = state.cursor.saturating_sub(1);
        }
        (KeyCode::Char('d'), KeyModifiers::CONTROL) => state.delete(),
        (KeyCode::Char('e'), KeyModifiers::CONTROL) => {
            state.cursor = state.query.chars().count();
        }
        (KeyCode::Char('f'), KeyModifiers::CONTROL) => {
            state.cursor = (state.cursor + 1).min(state.query.chars().count());
        }
        (KeyCode::Char('u'), KeyModifiers::CONTROL) => state.delete_to_start(),
        (KeyCode::Char('w'), KeyModifiers::CONTROL) => state.delete_previous_word(),
        (KeyCode::Char('c'), KeyModifiers::CONTROL) => return Ok(Some(TuiExit::Quit)),
        (KeyCode::Char('y'), KeyModifiers::CONTROL) => {
            if let Some(exit) = begin_action(state, PendingAction::Copy)? {
                return Ok(Some(exit));
            }
        }
        (KeyCode::Char('o'), KeyModifiers::CONTROL) => copy_session_id(state),
        (KeyCode::Char('p'), KeyModifiers::CONTROL) => state.show_preview = !state.show_preview,
        (KeyCode::Esc, _) => return Ok(Some(TuiExit::Quit)),
        (KeyCode::Enter, _) => {
            if let Some(exit) = begin_action(state, PendingAction::Resume)? {
                return Ok(Some(exit));
            }
        }
        (KeyCode::Up, _) | (KeyCode::Char('k'), KeyModifiers::CONTROL) => state.move_selection(-1),
        (KeyCode::Down, _) | (KeyCode::Char('j'), KeyModifiers::CONTROL) => state.move_selection(1),
        (KeyCode::PageUp, _) => state.move_selection(-10),
        (KeyCode::PageDown, _) => state.move_selection(10),
        (KeyCode::Tab, _) => {
            if !state.accept_suggestion() {
                state.cycle_agent(false);
            }
        }
        (KeyCode::BackTab, _) => state.cycle_agent(true),
        (KeyCode::Backspace, _) => state.backspace(),
        (KeyCode::Delete, _) => state.delete(),
        (KeyCode::Left, _) => state.cursor = state.cursor.saturating_sub(1),
        (KeyCode::Right, _) => state.cursor = (state.cursor + 1).min(state.query.chars().count()),
        (KeyCode::Home, _) => state.cursor = 0,
        (KeyCode::End, _) => state.cursor = state.query.chars().count(),
        (KeyCode::Char('+'), modifiers) if modifiers.contains(KeyModifiers::ALT) => {
            state.scroll_preview(-3);
        }
        (KeyCode::Char('-'), modifiers) if modifiers.contains(KeyModifiers::ALT) => {
            state.scroll_preview(3);
        }
        (KeyCode::Char(ch), KeyModifiers::NONE) | (KeyCode::Char(ch), KeyModifiers::SHIFT)
            if ch != '\n' && ch != '\r' =>
        {
            state.insert_char(ch);
        }
        _ => {}
    }

    Ok(None)
}

fn begin_action(state: &mut AppState, action: PendingAction) -> Result<Option<TuiExit>> {
    if state.search_pending() {
        state.set_status(PENDING_SEARCH_STATUS);
        return Ok(None);
    }
    let Some(session) = state.selected_session().cloned() else {
        return Ok(None);
    };

    let Some(adapter) = adapter_for(&session.agent) else {
        return finish_action(state, action, state.yolo || session.yolo, session);
    };
    let supports_yolo = adapter.supports_yolo();
    let asks_confirmation = adapter.asks_yolo_confirmation();
    if state.yolo || session.yolo || !supports_yolo || !asks_confirmation {
        return finish_action(state, action, state.yolo || session.yolo, session);
    }

    let normal_command = adapter.resume_command(&session, false);
    let yolo_command = adapter.resume_command(&session, true);
    state.modal = Some(YoloModal {
        action,
        session,
        normal_command,
        yolo_command,
        selected: false,
    });
    Ok(None)
}

fn handle_modal_key(state: &mut AppState, key: KeyEvent) -> Result<Option<TuiExit>> {
    let Some(modal) = state.modal.as_mut() else {
        return Ok(None);
    };

    match (key.code, key.modifiers) {
        (KeyCode::Esc, _) => state.modal = None,
        (KeyCode::Left, _) => modal.selected = false,
        (KeyCode::Right, _) => modal.selected = true,
        (KeyCode::Tab | KeyCode::BackTab, _) => {
            modal.selected = !modal.selected;
        }
        (KeyCode::Char('y') | KeyCode::Char('Y'), KeyModifiers::NONE | KeyModifiers::SHIFT) => {
            let action = modal.action;
            let session = modal.session.clone();
            state.modal = None;
            return finish_action(state, action, true, session);
        }
        (KeyCode::Char('n') | KeyCode::Char('N'), KeyModifiers::NONE | KeyModifiers::SHIFT) => {
            let action = modal.action;
            let session = modal.session.clone();
            state.modal = None;
            return finish_action(state, action, false, session);
        }
        (KeyCode::Enter, _) => {
            let yolo = modal.selected;
            let action = modal.action;
            let session = modal.session.clone();
            state.modal = None;
            return finish_action(state, action, yolo, session);
        }
        _ => {}
    }

    Ok(None)
}

fn finish_action(
    state: &mut AppState,
    action: PendingAction,
    yolo: bool,
    session: crate::model::Session,
) -> Result<Option<TuiExit>> {
    let Some(adapter) = adapter_for(&session.agent) else {
        state.show_notice("No resume command available for selected session");
        return Ok(None);
    };
    let command = adapter.resume_command(&session, yolo);
    match action {
        PendingAction::Resume => Ok(Some(TuiExit::Resume {
            command,
            directory: session.directory,
        })),
        PendingAction::Copy => {
            let command = shell_join(&command);
            let full = if session.directory.is_empty() {
                command
            } else {
                format!("cd {} && {}", shell_quote(&session.directory), command)
            };
            copy_to_clipboard(state, "copied", full);
            Ok(None)
        }
    }
}

fn copy_session_id(state: &mut AppState) {
    if state.search_pending() {
        state.set_status(PENDING_SEARCH_STATUS);
        return;
    }
    if let Some(id) = state.selected_session().map(|session| session.id.clone()) {
        copy_to_clipboard(state, "copied session ID", id);
    }
}

// Without a local clipboard (SSH, headless hosts), OSC 52 asks the terminal
// to copy instead. Terminals do not acknowledge it, so delivery is best effort.
fn copy_to_clipboard(state: &mut AppState, label: &str, text: String) {
    let copied = Clipboard::new()
        .and_then(|mut clipboard| clipboard.set_text(text.clone()))
        .is_ok()
        || execute!(io::stdout(), CopyToClipboard::to_clipboard_from(&text)).is_ok();
    state.show_notice(if copied {
        format!("{label}: {text}")
    } else {
        format!("clipboard unavailable: {text}")
    });
}
