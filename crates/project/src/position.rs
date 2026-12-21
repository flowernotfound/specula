//! Line and column positions, and how to split a string of the form `a.rs:12:7`.

/// Both line and column are 1-based.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Position {
    pub line: u32,
    pub column: Option<u32>,
}

fn numeric_suffix(text: &str) -> Option<(&str, &str)> {
    text.rsplit_once(':').filter(|(_, number)| {
        !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
    })
}

fn one_based(number: &str) -> Option<u32> {
    number.parse().ok().filter(|&number| number >= 1)
}

/// Returns empty when the end is not `:digits`. Otherwise lists the candidate that strips
/// `:line:column` first and the one that strips only `:line` after it. It does not check that the
/// numbers are at least 1.
pub fn position_candidates(arg: &str) -> Vec<(&str, &str, Option<&str>)> {
    let Some((rest, last)) = numeric_suffix(arg) else {
        return Vec::new();
    };
    let mut candidates = Vec::new();
    if let Some((path, line)) = numeric_suffix(rest) {
        candidates.push((path, line, Some(last)));
    }
    candidates.push((rest, last, None));
    candidates
}

/// Returns `None` when the line or column is not an integer of at least 1.
pub fn position_from(line: &str, column: Option<&str>) -> Option<Position> {
    let line = one_based(line)?;
    let column = match column {
        Some(column) => Some(one_based(column)?),
        None => None,
    };
    Some(Position { line, column })
}

/// Strips a trailing `:line` or `:line:column` (both integers of at least 1) and splits into a path
/// and a position. Returns `text` as it is when there is no position or the position is invalid
/// (`:0`, `:x`). Strips the position even when the remainder is empty, and returns an empty path.
pub fn split_position(text: &str) -> (&str, Option<Position>) {
    position_candidates(text)
        .into_iter()
        .find_map(|(path, line, column)| position_from(line, column).map(|pos| (path, Some(pos))))
        .unwrap_or((text, None))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Summary: Strips a trailing `:line` and `:line:column` into a position, strips even when the
    // remainder is empty, and returns an invalid position or a string without a position as it is.
    #[test]
    fn split_position_strips_valid_suffix_only() {
        // Act & Assert: Splits a line, a line and column, no position, 0, a line with a zero
        // column, a non-numeric ending, and `:5` whose remainder is empty.
        let at = |line, column| Some(Position { line, column });
        assert_eq!(split_position("a.rs:12"), ("a.rs", at(12, None)));
        assert_eq!(split_position("a.rs:12:7"), ("a.rs", at(12, Some(7))));
        assert_eq!(split_position("a.rs"), ("a.rs", None));
        assert_eq!(split_position("a.rs:0"), ("a.rs:0", None));
        assert_eq!(split_position("a.rs:3:0"), ("a.rs:3:0", None));
        assert_eq!(split_position("a.rs:x"), ("a.rs:x", None));
        assert_eq!(split_position(":5"), ("", at(5, None)));
    }
}
