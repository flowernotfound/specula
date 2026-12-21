use std::fmt;
use std::time::Duration;

pub const EXIT_AFTER_ENV: &str = "SPECULA_EXIT_AFTER_MS";

#[derive(Debug, PartialEq, Eq)]
pub struct InvalidExitAfter {
    value: String,
}

impl fmt::Display for InvalidExitAfter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "environment variable {EXIT_AFTER_ENV} has the value \"{}\", which is not an integer number of milliseconds\nhint: set it to an integer of 0 or more (for example, 2000) or unset it",
            self.value
        )
    }
}

impl std::error::Error for InvalidExitAfter {}

/// Returns `Ok(None)` when unset. A value that cannot be read as `u64` (an empty string, a
/// fraction, a negative value, one with a unit, or one with surrounding whitespace) is `Err`.
pub fn parse_exit_after(value: Option<&str>) -> Result<Option<Duration>, InvalidExitAfter> {
    let Some(value) = value else {
        return Ok(None);
    };
    value
        .parse::<u64>()
        .map(|ms| Some(Duration::from_millis(ms)))
        .map_err(|_| InvalidExitAfter {
            value: value.to_owned(),
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Summary: When unset, it does not exit automatically.
    #[test]
    fn unset_means_no_exit() {
        // Act & Assert: Passing None gives Ok(None).
        assert_eq!(parse_exit_after(None), Ok(None));
    }

    // Summary: The number is read as milliseconds.
    #[test]
    fn number_is_milliseconds() {
        // Act & Assert: 2000 becomes 2 seconds.
        assert_eq!(
            parse_exit_after(Some("2000")),
            Ok(Some(Duration::from_millis(2000)))
        );
    }

    // Summary: A value that cannot be read as an integer is an error, not ignored.
    #[test]
    fn non_numeric_is_error() {
        for value in ["abc", "", "-1", "1.5", "2000ms", " 2000"] {
            // Act: Pass a value that cannot be read as an integer.
            let result = parse_exit_after(Some(value));

            // Assert: It is an error that contains the value.
            let error = result.expect_err(value);
            assert!(error.to_string().contains(&format!("\"{value}\"")));
        }
    }

    // Summary: The error is written in English as a cause line and a hint line.
    #[test]
    fn error_is_in_english() {
        // Act: Pass a value that is not an integer.
        let error = parse_exit_after(Some("1.5")).unwrap_err();

        // Assert: The text is the cause and the hint.
        assert_eq!(
            error.to_string(),
            "environment variable SPECULA_EXIT_AFTER_MS has the value \"1.5\", which is not an integer number of milliseconds\nhint: set it to an integer of 0 or more (for example, 2000) or unset it"
        );
    }
}
