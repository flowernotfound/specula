//! The state of the update check that the windows show: whether a newer release is available.

use gpui::{App, Global};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum UpdateState {
    #[default]
    Idle,
    Available {
        version: String,
        notes_url: String,
    },
}

#[derive(Default)]
struct UpdateStatus(UpdateState);

impl Global for UpdateStatus {}

static IDLE: UpdateState = UpdateState::Idle;

pub fn state(cx: &App) -> &UpdateState {
    cx.try_global::<UpdateStatus>()
        .map_or(&IDLE, |status| &status.0)
}

/// Replaces the state and redraws the windows. Does nothing when `state` equals the current one.
pub fn set_state(state: UpdateState, cx: &mut App) {
    if self::state(cx) == &state {
        return;
    }
    cx.set_global(UpdateStatus(state));
    cx.refresh_windows();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn available(version: &str) -> UpdateState {
        UpdateState::Available {
            version: version.to_owned(),
            notes_url: format!("https://example.test/{version}"),
        }
    }

    // Summary: The state is `Idle` until it is set, and `set_state` replaces it.
    #[gpui::test]
    fn state_starts_idle_and_follows_set_state(cx: &mut gpui::TestAppContext) {
        // Act & Assert: Nothing has been set.
        assert_eq!(cx.update(|cx| state(cx).clone()), UpdateState::Idle);

        // Act: Set an available release.
        cx.update(|cx| set_state(available("1.2.3"), cx));

        // Assert: The state is the available release.
        assert_eq!(cx.update(|cx| state(cx).clone()), available("1.2.3"));

        // Act: Set it to idle.
        cx.update(|cx| set_state(UpdateState::Idle, cx));

        // Assert: The state is idle.
        assert_eq!(cx.update(|cx| state(cx).clone()), UpdateState::Idle);
    }
}
