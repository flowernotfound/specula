//! The state of the update check that the windows show: whether a newer release is available.

use gpui::{App, Global};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum UpdateState {
    #[default]
    Idle,
    /// A newer release exists that was not installed.
    Available {
        version: String,
        notes_url: String,
    },
    Downloading {
        version: String,
    },
    /// The new version has replaced the running app.
    Ready {
        version: String,
        notes_url: String,
    },
}

impl UpdateState {
    /// Whether the new version is being downloaded and installed, or already installed.
    pub fn is_installing_or_ready(&self) -> bool {
        matches!(
            self,
            UpdateState::Downloading { .. } | UpdateState::Ready { .. }
        )
    }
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
    use std::cell::Cell;
    use std::rc::Rc;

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

    // Summary: Only `Downloading` and `Ready` count as an install in progress or done.
    #[test]
    fn installing_or_ready_covers_only_those_two_states() {
        // Act & Assert: Each state.
        assert!(!UpdateState::Idle.is_installing_or_ready());
        assert!(!available("1.2.3").is_installing_or_ready());
        assert!(
            UpdateState::Downloading {
                version: "1.2.3".to_owned()
            }
            .is_installing_or_ready()
        );
        assert!(
            UpdateState::Ready {
                version: "1.2.3".to_owned(),
                notes_url: "https://example.test/1.2.3".to_owned()
            }
            .is_installing_or_ready()
        );
    }

    // Summary: `set_state` notifies the observers of the state only when the state changes.
    #[gpui::test]
    fn set_state_notifies_only_on_a_change(cx: &mut gpui::TestAppContext) {
        // Arrange: Count the notifications of the state.
        let count = Rc::new(Cell::new(0));
        let observed = count.clone();
        cx.update(|cx| {
            cx.observe_global::<UpdateStatus>(move |_| observed.set(observed.get() + 1))
                .detach();
        });

        // Act: Set the same state twice, then another one.
        cx.update(|cx| set_state(available("1.2.3"), cx));
        cx.update(|cx| set_state(available("1.2.3"), cx));
        let after_same = count.get();
        cx.update(|cx| set_state(available("1.2.4"), cx));

        // Assert: Only the changes notified.
        assert_eq!(after_same, 1);
        assert_eq!(count.get(), 2);
    }
}
