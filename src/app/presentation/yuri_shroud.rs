//! Reversible full-map presentation for the Yuri assistant.
//! The simulation's exploration, cloak detection and tactical input stay live.

use crate::app::AppState;
use crate::render::shroud_buffer::ShroudBuffer;
use crate::ui::game_screen::GameScreen;

pub(crate) fn available(state: &AppState) -> bool {
    state.frontend.screen == GameScreen::InGame
        && state.match_state.sim_runtime.is_installed()
        && !state.platform.capture_presentation.map_picture
}

/// Full visibility for drawing only. Input keeps the original view rules.
pub(crate) fn full_visibility(state: &AppState) -> bool {
    let matched = &state.match_state;
    matched.sandbox_full_visibility
        || (matched.match_presentation.yuri_assistant.shroud_disabled() && available(state))
}

/// Every world pass binds neutral A when its retained fog source is absent.
pub(crate) fn a_plane(
    source: Option<&ShroudBuffer>,
    full_visibility: bool,
) -> Option<&ShroudBuffer> {
    if full_visibility { None } else { source }
}

pub(crate) fn toggle(state: &mut AppState) -> bool {
    if !available(state) {
        return false;
    }
    let presentation = &mut state.match_state.match_presentation;
    let disabled = !presentation.yuri_assistant.shroud_disabled();
    presentation.yuri_assistant.set_shroud_disabled(disabled);
    if !disabled && let Some(buffer) = &mut presentation.shroud_buffer {
        buffer.mark_stale();
    }
    state.platform.window.request_redraw();
    true
}
