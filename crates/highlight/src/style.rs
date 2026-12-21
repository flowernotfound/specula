#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    Keyword,
    String,
    Comment,
    Function,
    Type,
    Constant,
    Number,
    Property,
    Variable,
    Operator,
    Punctuation,
    Heading,
    Emphasis,
    Strong,
    Code,
    Link,
}

pub(crate) const NAMES: &[(&str, Style)] = &[
    ("comment", Style::Comment),
    ("keyword", Style::Keyword),
    ("variable.builtin", Style::Keyword),
    ("string", Style::String),
    ("string.escape", Style::Constant),
    ("string.special.key", Style::Property),
    ("escape", Style::Constant),
    ("function", Style::Function),
    ("constructor", Style::Type),
    ("type", Style::Type),
    ("constant", Style::Constant),
    ("boolean", Style::Constant),
    ("label", Style::Constant),
    ("number", Style::Number),
    ("property", Style::Property),
    ("attribute", Style::Property),
    ("variable", Style::Variable),
    ("embedded", Style::Variable),
    ("operator", Style::Operator),
    ("punctuation", Style::Punctuation),
    ("text.title", Style::Heading),
    ("text.emphasis", Style::Emphasis),
    ("text.strong", Style::Strong),
    ("text.literal", Style::Code),
    ("text.uri", Style::Link),
    ("text.reference", Style::Link),
    ("tag", Style::Keyword),
];

#[cfg(test)]
mod tests {
    use super::*;

    // Summary: The mapping between capture names and Style is pinned exactly, row by row.
    #[test]
    fn names_map_to_the_expected_styles() {
        // Act & Assert: The pairs of name and Style, including their order, match the table below.
        assert_eq!(
            NAMES,
            [
                ("comment", Style::Comment),
                ("keyword", Style::Keyword),
                ("variable.builtin", Style::Keyword),
                ("string", Style::String),
                ("string.escape", Style::Constant),
                ("string.special.key", Style::Property),
                ("escape", Style::Constant),
                ("function", Style::Function),
                ("constructor", Style::Type),
                ("type", Style::Type),
                ("constant", Style::Constant),
                ("boolean", Style::Constant),
                ("label", Style::Constant),
                ("number", Style::Number),
                ("property", Style::Property),
                ("attribute", Style::Property),
                ("variable", Style::Variable),
                ("embedded", Style::Variable),
                ("operator", Style::Operator),
                ("punctuation", Style::Punctuation),
                ("text.title", Style::Heading),
                ("text.emphasis", Style::Emphasis),
                ("text.strong", Style::Strong),
                ("text.literal", Style::Code),
                ("text.uri", Style::Link),
                ("text.reference", Style::Link),
                ("tag", Style::Keyword),
            ]
        );
    }
}
