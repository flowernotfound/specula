use std::thread;
use std::time::{Duration, Instant};

/// Upper bound on waiting; if the condition has not held by then, something is broken.
pub const TIMEOUT: Duration = Duration::from_secs(10);

pub const POLL_INTERVAL: Duration = Duration::from_millis(5);

/// Returns `true` once the condition holds within `TIMEOUT`; otherwise checks once more after the
/// deadline and returns that result.
pub fn wait_until(condition: impl FnMut() -> bool) -> bool {
    wait_until_within(TIMEOUT, condition)
}

/// Panics with `what` when `wait_until` returns `false`.
pub fn assert_eventually(what: &str, condition: impl FnMut() -> bool) {
    assert_within(TIMEOUT, what, condition);
}

fn assert_within(timeout: Duration, what: &str, condition: impl FnMut() -> bool) {
    assert!(wait_until_within(timeout, condition), "{what}");
}

fn wait_until_within(timeout: Duration, mut condition: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if condition() {
            return true;
        }
        thread::sleep(POLL_INTERVAL);
    }
    condition()
}

#[cfg(test)]
mod tests {
    use super::*;

    // Summary: A condition that already holds is checked once and returns true.
    #[test]
    fn returns_true_when_the_condition_holds_at_once() {
        // Arrange: Prepare an always-true condition that counts how many times it is called.
        let mut calls = 0;

        // Act: Wait.
        let held = wait_until(|| {
            calls += 1;
            true
        });

        // Assert: It returns true and the condition is checked only once.
        assert!(held);
        assert_eq!(calls, 1);
    }

    // Summary: A condition that holds on a later call returns true at that point and stops being
    // checked.
    #[test]
    fn returns_true_as_soon_as_the_condition_starts_to_hold() {
        // Arrange: Prepare a condition that becomes true from the third call.
        let mut calls = 0;

        // Act: Wait.
        let held = wait_until(|| {
            calls += 1;
            calls == 3
        });

        // Assert: It returns true and checking stops at the third call.
        assert!(held);
        assert_eq!(calls, 3);
    }

    // Summary: A condition that does not hold by the deadline returns false.
    #[test]
    fn returns_false_when_the_condition_never_holds() {
        // Act: Wait for a condition that never holds, with a short deadline.
        let held = wait_until_within(Duration::from_millis(30), || false);

        // Assert: It returns false.
        assert!(!held);
    }

    // Summary: The condition is checked once more after the deadline and that result is returned.
    #[test]
    fn checks_once_more_after_the_deadline() {
        // Arrange: Prepare a condition whose first check runs past the deadline and which is true
        // from the second check.
        let mut calls = 0;

        // Act: Wait with a short deadline.
        let held = wait_until_within(Duration::from_millis(20), || {
            calls += 1;
            if calls == 1 {
                thread::sleep(Duration::from_millis(40));
                return false;
            }
            true
        });

        // Assert: The final check after the deadline returns true.
        assert!(held);
        assert_eq!(calls, 2);
    }

    // Summary: Passing a condition that never holds to assert_within panics with a message
    // containing what.
    #[test]
    #[should_panic(expected = "never arrives")]
    fn assert_within_panics_with_the_message_when_the_condition_never_holds() {
        // Act & Assert: Checking a condition that never holds with a short deadline panics with
        // what.
        assert_within(Duration::from_millis(20), "never arrives", || false);
    }

    // Summary: Passing a condition that holds to assert_eventually does not panic.
    #[test]
    fn assert_eventually_returns_when_the_condition_holds() {
        // Act & Assert: Checking a condition that holds does not panic.
        assert_eventually("arrives at once", || true);
    }
}
