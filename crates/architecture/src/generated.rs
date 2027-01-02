//! The HCL that is written from task definitions and templates, and the file that each of its
//! lines comes from.

use crate::model::Location;

/// The HCL parser limits the nesting, so values that are deeper than this are flattened.
pub(crate) const MAX_WRITTEN_DEPTH: usize = 32;

#[derive(Default)]
pub(crate) struct Lines {
    pub(crate) text: String,
    /// One for each line of `text`.
    pub(crate) origins: Vec<Location>,
}

impl Lines {
    pub(crate) fn push(&mut self, line: &str, origin: Location) {
        self.text.push_str(line);
        self.text.push('\n');
        self.origins.push(origin);
    }
}

pub(crate) fn is_identifier(name: &str) -> bool {
    name.starts_with(|first: char| first.is_ascii_alphabetic() || first == '_')
        && name
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || "_-".contains(character))
}

/// An HCL string literal without interpolations. Control characters become spaces.
pub(crate) fn quoted(text: &str) -> String {
    let escaped: String = text
        .chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect::<String>()
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace("${", "$${")
        .replace("%{", "%%{");
    format!("\"{escaped}\"")
}
