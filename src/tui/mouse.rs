//! Mouse clicks. Each frame records the clickable areas it draws, and a click
//! runs the action of the topmost area under the pointer. Hit-testing then
//! matches what is on screen, including rows that move with scrolling.

use std::cell::RefCell;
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
