//! Reversible full-map presentation for the Yuri assistant.
//! The simulation's exploration, cloak detection and tactical input stay live.

use super::world::PresentationMatch as MatchState;
use super::yuri_assistant::AppState;
use crate::app::PlatformState;
use crate::render::shroud_buffer::ShroudBuffer;
use crate::ui::game_screen::GameScreen;

pub(crate) fn available(state: &AppState) -> bool {
    available_for(
        &state.platform,
        &state.frontend.screen,
        &state.match_state.as_view(),
    )
}

pub(crate) fn available_for(
    platform: &PlatformState,
    screen: &GameScreen,
    matched: &MatchState,
) -> bool {
    *screen == GameScreen::InGame
        && matched.sim_runtime.is_installed()
        && !platform.capture.map_picture()
}

/// Full visibility for drawing only. Input keeps the original view rules.
pub fn full_visibility(state: &AppState) -> bool {
    full_visibility_for(
        &state.platform,
        &state.frontend.screen,
        &state.match_state.as_view(),
    )
}

pub(crate) fn full_visibility_for(
    platform: &PlatformState,
    screen: &GameScreen,
    matched: &MatchState,
) -> bool {
    matched.sandbox_full_visibility()
        || (matched.match_presentation.yuri_assistant.shroud_disabled()
            && available_for(platform, screen, matched))
}

/// Every world pass binds neutral A when its retained fog source is absent.
pub(crate) fn a_plane(
    source: Option<&ShroudBuffer>,
    full_visibility: bool,
) -> Option<&ShroudBuffer> {
    if full_visibility { None } else { source }
}

pub fn toggle(state: &mut AppState) -> bool {
    if !available(state) {
        return false;
    }
    let presentation = &mut state.match_state.match_presentation;
    let disabled = !presentation.yuri_assistant.shroud_disabled();
    presentation.yuri_assistant.set_shroud_disabled(disabled);
    if !disabled && let Some(buffer) = presentation.atlases_mut().shroud_buffer_mut() {
        buffer.mark_stale();
    }
    state.platform.window.request_redraw();
    true
}
