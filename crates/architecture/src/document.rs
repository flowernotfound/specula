//! Builds a tree with line numbers from the events of a JSON or YAML text.

use saphyr_parser::{Event, Parser, ScalarStyle};

pub(crate) const MAX_DEPTH: usize = 64;

pub(crate) struct Node {
    /// 1-based.
    pub(crate) line: usize,
    pub(crate) value: Value,
}

pub(crate) enum Value {
    Mapping(Vec<(String, Node)>),
    Sequence(Vec<Node>),
    Scalar(String),
    /// A null or an alias.
    Empty,
}

impl Node {
    pub(crate) fn get(&self, key: &str) -> Option<&Node> {
        match &self.value {
            Value::Mapping(entries) => entries
                .iter()
                .find(|(candidate, _)| candidate == key)
                .map(|(_, node)| node),
            _ => None,
        }
    }

    pub(crate) fn text(&self) -> Option<&str> {
        match &self.value {
            Value::Scalar(text) => Some(text),
            _ => None,
        }
    }

    pub(crate) fn items(&self) -> &[Node] {
        match &self.value {
            Value::Sequence(items) => items,
            _ => &[],
        }
    }
}

pub(crate) struct SyntaxError {
    /// 1-based.
    pub(crate) line: usize,
    pub(crate) message: String,
}

enum Open {
    /// The key is `None` until it is read, and `Some(None)` when it is not a scalar.
    Mapping(Vec<(String, Node)>, Option<Option<String>>),
    Sequence(Vec<Node>),
}

/// The first document of `text`, or `None` when it has no document.
pub(crate) fn parse(text: &str) -> Result<Option<Node>, SyntaxError> {
    let text = without_surrogate_escapes(text);
    let mut open: Vec<(usize, Open)> = Vec::new();
    for item in Parser::new_from_str(&text) {
        let (event, span) = item.map_err(|error| SyntaxError {
            line: error.marker().line(),
            message: error.info().to_string(),
        })?;
        let line = span.start.line();
        let node = match event {
            Event::MappingStart(..) | Event::SequenceStart(..) => {
                if open.len() == MAX_DEPTH {
                    return Err(SyntaxError {
                        line,
                        message: format!("more than {MAX_DEPTH} levels of nesting"),
                    });
                }
                let started = match event {
                    Event::MappingStart(..) => Open::Mapping(Vec::new(), None),
                    _ => Open::Sequence(Vec::new()),
                };
                open.push((line, started));
                continue;
            }
            Event::MappingEnd | Event::SequenceEnd => {
                let Some((line, ended)) = open.pop() else {
                    continue;
                };
                let value = match ended {
                    Open::Mapping(entries, _) => Value::Mapping(entries),
                    Open::Sequence(items) => Value::Sequence(items),
                };
                Node { line, value }
            }
            Event::Scalar(text, style, ..) => {
                let is_null = style == ScalarStyle::Plain
                    && matches!(text.as_ref(), "" | "~" | "null" | "Null" | "NULL");
                let value = if is_null {
                    Value::Empty
                } else {
                    Value::Scalar(text.into_owned())
                };
                Node { line, value }
            }
            Event::Alias(_) => Node {
                line,
                value: Value::Empty,
            },
            _ => continue,
        };
        match open.last_mut() {
            None => return Ok(Some(node)),
            Some((_, Open::Sequence(items))) => items.push(node),
            Some((_, Open::Mapping(entries, key))) => match key.take() {
                None => {
                    *key = Some(match node.value {
                        Value::Scalar(text) => Some(text),
                        _ => None,
                    });
                }
                Some(Some(key)) => entries.push((key, node)),
                Some(None) => {}
            },
        }
    }
    Ok(None)
}

/// YAML rejects the `\uD800` to `\uDFFF` escapes, with which JSON writes characters above U+FFFF.
/// Each one is replaced with as many letters, so that no line or column moves.
fn without_surrogate_escapes(text: &str) -> String {
    let mut bytes = text.as_bytes().to_vec();
    let mut index = 0;
    while index + 1 < bytes.len() {
        if bytes[index] != b'\\' {
            index += 1;
            continue;
        }
        let is_surrogate = matches!(
            bytes.get(index + 1..index + 6),
            Some([b'u', b'd' | b'D', b'8'..=b'9' | b'a'..=b'f' | b'A'..=b'F', third, fourth])
                if third.is_ascii_hexdigit() && fourth.is_ascii_hexdigit()
        );
        if is_surrogate {
            bytes[index..index + 6].fill(b'x');
            index += 6;
        } else {
            index += 2;
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}
