//! Mouse clicks. Each frame records the clickable areas it draws, and a click
//! runs the action of the topmost area under the pointer. Hit-testing then
//! matches what is on screen, including rows that move with scrolling.

use std::cell::RefCell;
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::Result;
use ratatui::layout::{Position, Rect};

use super::TuiExit;
use super::input::{begin_action, confirm_modal};
use super::state::{AppState, PendingAction};

/// Longest pause between two clicks on the same session that resumes it.
pub(super) const DOUBLE_CLICK_INTERVAL: Duration = Duration::from_millis(400);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ClickTarget {
    /// A result row, by its index in the visible results.
    Result(usize),
    /// An agent filter tab. `None` is the All tab.
    AgentTab(Option<&'static str>),
    /// A yolo confirmation button.
    YoloButton { yolo: bool },
    /// Inside a modal, away from its buttons. The click does nothing.
    Modal,
    /// Outside the open modal or help. The click closes it.
    Dismiss,
}

impl ClickTarget {
    /// Whether a click here does something. These targets draw a hover
    /// highlight, and the pointer shows a hand over them.
    fn is_action(self) -> bool {
        matches!(
            self,
            Self::Result(_) | Self::AgentTab(_) | Self::YoloButton { .. }
        )
    }
}

/// The clickable areas of the last drawn frame, in drawing order.
#[derive(Default)]
pub(super) struct ClickRegions(RefCell<Vec<(Rect, ClickTarget)>>);

impl ClickRegions {
    pub(super) fn clear(&self) {
        self.0.borrow_mut().clear();
    }

    pub(super) fn add(&self, area: Rect, target: ClickTarget) {
        if !area.is_empty() {
            self.0.borrow_mut().push((area, target));
        }
    }

    /// The target drawn last, so on top, at the given cell.
    pub(super) fn target_at(&self, column: u16, row: u16) -> Option<ClickTarget> {
        self.0
            .borrow()
            .iter()
            .rev()
            .find(|(area, _)| area.contains(Position::new(column, row)))
            .map(|(_, target)| *target)
    }
}

/// The session clicked last, to recognize a double click.
pub(super) struct LastClick {
    at: Instant,
    agent: String,
    id: String,
}

/// Runs the action under a left click at `column`, `row`.
pub(super) fn handle_click(
    state: &mut AppState,
    column: u16,
    row: u16,
    now: Instant,
) -> Result<Option<TuiExit>> {
    let previous = state.last_click.take();
    let Some(target) = state.click_regions.target_at(column, row) else {
        return Ok(None);
    };
    if !matches!(target, ClickTarget::Result(_)) {
        // These clicks change the layout. Ignore further clicks until the
        // next frame records the new areas.
        state.click_regions.clear();
    }

    match target {
        ClickTarget::Result(index) => {
            let Some(session) = state.visible.get(index) else {
                return Ok(None);
            };
            let (agent, id) = (session.agent.clone(), session.id.clone());
            state.select(index);
            let double = previous.is_some_and(|previous| {
                now.saturating_duration_since(previous.at) <= DOUBLE_CLICK_INTERVAL
                    && previous.agent == agent
                    && previous.id == id
            });
            if double {
                return begin_action(state, PendingAction::Resume);
            }
            state.last_click = Some(LastClick { at: now, agent, id });
        }
        ClickTarget::AgentTab(agent) => state.set_agent_filter(agent),
        ClickTarget::YoloButton { yolo } => return confirm_modal(state, yolo),
        ClickTarget::Modal => {}
        ClickTarget::Dismiss => {
            state.show_help = false;
            state.modal = None;
        }
    }
    Ok(None)
}

/// Records the pointer position from a mouse move. Returns whether a hover
/// highlight changed, so the screen needs a redraw.
pub(super) fn handle_move(state: &mut AppState, column: u16, row: u16) -> bool {
    state.mouse_position = Some((column, row));
    refresh_hover(state)
}

/// Finds the target under the pointer in the last drawn frame. Call it after
/// each draw too, because the screen can change under a still pointer.
/// Returns whether a hover highlight changed.
pub(super) fn refresh_hover(state: &mut AppState) -> bool {
    let hover = state
        .mouse_position
        .and_then(|(column, row)| state.click_regions.target_at(column, row));
    let previous = std::mem::replace(&mut state.hover, hover);
    previous != hover
        && (previous.is_some_and(ClickTarget::is_action)
            || hover.is_some_and(ClickTarget::is_action))
}

/// Set once fast-resume shows a hand pointer, so exit can restore the
/// terminal's default pointer, including after a panic.
static POINTER_CHANGED: AtomicBool = AtomicBool::new(false);

/// Shows a hand pointer over click targets and the default pointer elsewhere.
/// It writes an OSC 22 sequence only when the shape changes. Terminals without
/// OSC 22 support ignore it.
pub(super) fn sync_pointer(state: &mut AppState, out: &mut impl Write) -> io::Result<()> {
    let hand = state.hover.is_some_and(ClickTarget::is_action);
    if hand == state.pointer_hand {
        return Ok(());
    }
    state.pointer_hand = hand;
    if hand {
        POINTER_CHANGED.store(true, Ordering::Relaxed);
    }
    write!(
        out,
        "\x1b]22;{}\x07",
        if hand { "pointer" } else { "default" }
    )?;
    out.flush()
}

/// Restores the terminal's default pointer if fast-resume changed it.
pub(super) fn reset_pointer(out: &mut impl Write) {
    if POINTER_CHANGED.swap(false, Ordering::Relaxed) {
        let _ = write!(out, "\x1b]22;default\x07");
        let _ = out.flush();
    }
}
